import { dequal } from 'dequal/lite';
import { retainJobProgress } from './job-observation';
import { RecoveryBackoff } from './recovery';
import {newerThreadStatus, statusPage, statusPageSize, ThreadStatusNotifications} from '../../../protocol/app-server/thread-status';
import type {ThreadStatusEntry} from '../../../protocol/app-server/v110';
import {credentialSubprotocol} from '../../../protocol/app-server/auth';
import {randomUuid} from '../../../protocol/app-server/random';
import { ServerCallbacks, type HostToolHandler, type ProviderRequest } from '../../../protocol/app-server/callbacks';
import { AuxiliaryQuestions } from './auxiliary';
import { parseTransportJson } from '../../shared/json-numbers';
import { ViewSubscription, validateRootCheckpoint } from '../../../protocol/app-server/observation';
import { SessionLifecycles } from './session-lifecycle/system';
import { emptyFacts, type Observation, type LifecycleFacts, type SessionLifecyclePort } from './session-lifecycle/port';
import { lifecycleAvailability, type LifecycleContext } from './session-lifecycle/machine';
import { AgentMeters } from './agent-meters';
import { AttachmentIntakes } from './uploads';
import { checkpointSnapshot } from '../../../protocol/app-server/projection';
import { SourceRepairObserver } from './source-repairs';
import { SessionCatalog } from './session-catalog';
import { SessionReads } from './session-reads';
import { ReadingNavigation } from './reading';
import { ColdReads, isDurableColdRead } from './cold-reads';
import { TraceReads, type LoadTraceDetailOptions } from './trace-reads';
import { SessionControls } from './session-controls';
import { observeCompactionNotices } from './compaction-notices';
import { observeRetrySchedules } from './model-retry-timing';
import { ModelSelection } from './model-selection';
import { Interactions } from './interactions';
import { SessionUploads, uploadFileRefKey, uploadReceiptKey, type UploadAttachmentKey } from './session-uploads';
import { ConfigurationObservations } from './configuration-observations';
import { inputTarget, sameTarget, sameInputTarget } from '../../../protocol/app-server/attachment-identity';
import { SessionExportController } from "./session-export";
import { detachTraceTransport, refreshTrace, replaceTrace, restoreTraceSelection, traceInterestBatches, traceInterests } from './trace';
import type {
  TraceToolLocator, PendingInboundRef, SessionInputTarget, AttachmentTarget, GoalMutation, GoalRef, InteractionRef, InteractionResponse, MethodResult, Notification,
  Request1, Response, ViewSnapshot, ViewCheckpoint,
  UserInputBlock, UploadReceipt, UploadedFile, SessionModelConfig, ViewInteractionHeader,
} from '../../../protocol/app-server/v110';
import { transferUpload } from '../../../protocol/app-server/upload';
import { refreshTranscript, replaceTranscript, type TurnSelection } from './transcript';
import { acceptedSubmission, RequestPipeline } from './request-pipeline';
import { ToolCatalogReads } from './tool-catalog';
import { RequestAdmissionDeferred, RequestNotDispatched, RpcFailure, isOutcomeUncertain } from './errors';
import { type CancellationTarget, type ClientView, type ConnectionState, type OperationAdmission, type SessionView, type SessionSummary, type Socket, type SocketFactory, type Submission } from './contracts';


const retryableClose = (code: number) => ![1002, 1003, 1008, 4001, 4003, 4401, 4403].includes(code);

function retryableObservation(error: unknown) {
  if (!(error instanceof RpcFailure)) return false;
  const kind = error.error.data?.kind;
  return kind === 'observation_unavailable' || kind === 'request_capacity';
}

function attachedTotals(view: SessionView, conversationId?: string): SessionView['statisticsPreview'] {
  const statistics = view.snapshot?.transcript.statistics;
  const cut = view.checkpoint?.read_cut;
  if (conversationId && statistics && cut?.conversation_id === conversationId) {
    return { conversationId, statistics, cut, occupancy: view.snapshot?.context?.occupancy };
  }
}

function requiresAttachment(entry?: ThreadStatusEntry | null) {
  return entry?.status.type === 'active' || entry?.status.type === 'systemError';
}

type SessionAdmission = (id: string, current: () => boolean) => Promise<false | OperationAdmission>;
interface SessionAdmissionOwner { readonly admit: SessionAdmission }
interface SessionRefresh { readonly work: Promise<void>; dirty: boolean }
/** One native rustX connection. All retained snapshots are replaceable read caches.
 * Runtime events fold below React; snapshots initialize or repair exact attachments. */
type InputResult = Extract<MethodResult, { type: 'inbound_accepted' | 'turn_input_accepted' }>;
type SendOptions = {
  acknowledged?: (result: InputResult) => void;
  rejected?: (reason?: string) => void;
  dispatchCurrent?: (() => boolean) | OperationAdmission;
  destination?: SessionInputTarget;
};

export class AppServerClient {
  readonly agentMeters = new AgentMeters(async (target, id, current) => {
    let acknowledged = false;
    try {
      const result = await this.request({ method: 'agent/statistics', params: { target, agent_id: id } }, 'agent_statistics', () => { acknowledged = true; }, current);
      return { settled: true, metrics: result.metrics };
    } catch (error) {
      if (error instanceof RequestAdmissionDeferred) return { settled: true, deferred: error.revision };
      return { settled: acknowledged || error instanceof RpcFailure || error instanceof RequestNotDispatched,
        error: error instanceof Error ? error.message : String(error) };
    }
  });
  readonly toolCatalog = new ToolCatalogReads();
  readonly attachmentIntakes = new AttachmentIntakes();
  /** Final client lifetime ends only explicitly, never on a component unmount. */
  dispose() { this.attachmentIntakes.dispose(); for (const listener of [...this.disposeListeners]) listener(); this.disposeListeners.clear(); this.scheduleListeners.clear(); return this.disconnect(); }
  private disposeListeners = new Set<() => void>();
  private authorityListeners = new Set<() => void>();
  /** Application owners whose local intent lives exactly as long as this client. */
  onDispose = (listener: () => void) => { this.disposeListeners.add(listener); return () => { this.disposeListeners.delete(listener); }; };
  /** Application owners that must fence work of a replaced App Server authority. */
  onAuthorityRetired = (listener: () => void) => { this.authorityListeners.add(listener); return () => { this.authorityListeners.delete(listener); }; };
  private socket?: Socket;
  readonly callbacks = new ServerCallbacks(async message => {
    const socket = this.socket;
    if (!socket || !this.initialized) throw new Error('Connection is unavailable. Response not sent.');
    socket.send(JSON.stringify(message));
  });
  installHostToolHandler(namespace: string | undefined, name: string, handler: HostToolHandler) { return this.callbacks.installHandler(namespace, name, handler); }
  private readonly providerRequest: ProviderRequest = params => this.request({ method: 'thread/tools/provide', params }, 'thread_tools_provided');
  provideHostTools(target: AttachmentTarget, enabled: boolean) {
    return this.callbacks.provide(target, enabled, this.providerRequest);
  }

  private initialized = false;
  private readonly sourceRepairs = new SourceRepairObserver({
    request: (...args) => this.request(...args),
    connection: () => ({ generation: this.state.generation, authorityId: this.state.authorityId }),
    current: (generation, authorityId) => this.current(generation) && this.initialized && (authorityId === undefined || this.state.authorityId === authorityId),
    held: () => this.state.sourceRepairs ?? {},
    publish: sourceRepairs => this.publish({ sourceRepairs }),
  });
  private listeners = new Set<() => void>();
  private scheduleListeners = new Set<() => void>();
  subscribeScheduleChanges = (listener: () => void) => { this.scheduleListeners.add(listener); return () => { this.scheduleListeners.delete(listener); }; };
  private readonly pipeline = new RequestPipeline({
    timeoutMs: () => this.timeoutMs,
    socket: () => this.socket,
    initialized: () => this.initialized,
    state: () => this.state,
    current: generation => this.current(generation),
    lose: (generation, transient) => this.lose(generation, transient),
    claimLifecycleAdmission: admission => this.lifecycleAdmissions.delete(admission),
    observes: (id, admission) => this.lifecycles.observes(id, admission),
    controls: (id, admission) => this.isAttachmentControlCurrent(id, admission),
    inboundChanged: id => this.publishInbound(id),
    inboundAnswered: (id, accepted) => { this.publishInbound(id, accepted); this.settleSubmissions(id); },
    uncertainCommit: operation => this.publish({ uncertain: [...this.state.uncertain, operation] }),
    admissionAvailable: revision => this.agentMeters.admissionAvailable(revision),
  });
  /** Correlation only. No call is ever retried. Every payload is a generated union. */
  request<T extends MethodResult['type']>(operation: Request1, expected: T | readonly T[], acknowledged?: (result: Extract<MethodResult, { type: T }>) => void, dispatchCurrent?: (() => boolean) | OperationAdmission, observationSignal?: AbortSignal): Promise<Extract<MethodResult, { type: T }>> {
    return this.pipeline.request(operation, expected, acknowledged, dispatchCurrent, observationSignal);
  }
  private observationRetries = new Map<string, RecoveryBackoff>();
  private refreshes = new Map<string, SessionRefresh>();
  private subscriptions = new Map<string, ViewSubscription>();
  private readonly recentHistory = new Map<string, { preview: NonNullable<SessionView['preview']>; bytes: number }>();

  private rememberHistory(id: string, view: SessionView): SessionView['readingBookmark'] {
    this.recentHistory.delete(id);
    const conversation_id = view.snapshot?.conversation_id ?? view.preview?.conversationId;
    if (view.closed || !conversation_id) return;
    const window = (view.history ?? view.preview?.history)?.window;
    const anchor = window?.page.entries?.find(entry => entry.cursor === window.target_cursor)
      ?? window?.page.entries?.find(entry => entry.item.type === 'message');
    const pending = view.readingBookmark?.conversationId === conversation_id ? view.readingBookmark : undefined;
    const message = anchor?.item.type === 'message' ? anchor.item.message.id : pending?.message;
    const ledger = view.trace ?? view.tracePreview?.cache;
    const trace = ledger?.selection?.id ?? ledger?.pendingSelection;
    const bookmark = message || trace ? { conversationId: conversation_id, message, trace } : undefined;
    const transcript = view.snapshot?.transcript;
    let history = transcript ? view.history ?? replaceTranscript(transcript) : view.preview?.history;
    if (!history || !transcript && (history.error || history.loading)) return bookmark;
    const budget = 1024 * 1024;
    const encoder = new TextEncoder();
    const size = (history: NonNullable<SessionView['history']>) => encoder.encode(
      JSON.stringify({ page: history.page, window: history.window && { ...history.window, page: undefined } })
    ).length;
    let bytes = size(history);
    if (bytes > budget && transcript) {
      history = replaceTranscript(transcript);
      bytes = size(history);
    }
    if (bytes > budget) return bookmark;
    const preview = { conversationId: conversation_id, history };
    this.recentHistory.set(id, { preview, bytes });
    let total = Array.from(this.recentHistory.values()).reduce((sum, entry) => sum + entry.bytes, 0);
    for (const [key, entry] of this.recentHistory) {
      if (this.recentHistory.size <= 32 && total <= 16 * 1024 * 1024) break;
      total -= entry.bytes;
      this.recentHistory.delete(key);
    }
    return bookmark;
  }
  private readonly lifecycles = new SessionLifecycles({
    transport: () => ({ generation: this.state.generation, connected: this.initialized }),
    port: id => this.lifecyclePort(id),
    project: (id, current, previous) => this.projectLifecycle(id, current, previous),
  });
  private state: ClientView = {
    connection: 'disconnected', generation: 0, sessions: [], views: {}, uncertain: [], interactionOperations: {},
  };
  constructor(private readonly socketFactory: SocketFactory = (url, protocols) => new WebSocket(url, protocols), private readonly timeoutMs = 30_000, private readonly uploadCarrier = transferUpload) {
    this.callbacks.onChange(thread => {
      if (!thread) return;
      const view = Object.values(this.state.views).find(row => row.target?.conversation_id === thread);
      if (!view) return;
      this.interactions.reconcile(view.id);
      this.publish({});
    });
  }
  subscribe = (listener: () => void) => { this.listeners.add(listener); return () => { this.listeners.delete(listener); }; };
  getSnapshot = () => this.state;
  readonly auxiliary = new AuxiliaryQuestions(this);
  hasAuxiliaryAuthority(id: string): boolean {
    return this.initialized && this.state.capabilities?.delivery_access === true && this.state.connection === "connected" && this.lifecycles.observes(id, this.state.views[id]?.attachmentObservation);
  }
  isAttachmentObservationCurrent(id: string, admission: SessionView['attachmentObservation']): boolean {
    return this.lifecycles.observes(id, admission);
  }
  isAttachmentControlCurrent(id: string, admission: SessionView['attachmentObservation']): boolean {
    return !!this.state.views[id]?.snapshot && this.subscriptions.get(id)?.phase === 'following'
      && this.lifecycles.controls(id, admission);
  }
  private readonly statusNotifications = new ThreadStatusNotifications();
  private statusGapQueued = false;
  private readonly statusSnapshotCut = new WeakMap<SessionSummary,number>();
  private readonly statusSnapshotEpoch = new WeakMap<ThreadStatusEntry,number>();
  private threadStatusSince(threadId:string,cut:number,previous?:ThreadStatusEntry|null):ThreadStatusEntry|undefined {
    return this.statusNotifications.latestSince(threadId,cut,previous,
      this.state.sessions.find(row=>row.thread_id===threadId)?.thread_status,
      ...Object.values(this.state.views).flatMap(view=>[view.threadStatus,view.summary?.thread_status]));
  }
  private mergeSummaryStatus(row: SessionSummary, previous?: ThreadStatusEntry|null): SessionSummary {
    if(row.thread_status===undefined)return row;
    const threadId=row.thread_id??row.thread_status?.threadId;
    if (!threadId) return row;
    const currentEpoch=this.statusRepairEpoch;
    const freshPrevious=previous&&(this.statusSnapshotEpoch.get(previous)??0)===currentEpoch?previous:undefined;
    const status = !row.thread_status ? this.threadStatusSince(threadId,this.statusSnapshotCut.get(row)??this.statusNotifications.checkpoint(),previous) : (this.statusSnapshotEpoch.get(row.thread_status)??0)!==currentEpoch
      ? this.statusNotifications.latest(row.thread_status.threadId)??freshPrevious
      : this.statusNotifications.snapshot(row.thread_status, freshPrevious);
    if(!row.thread_status&&!status)this.revokeStatusProof(threadId,previous);
    if (!status && row.thread_status && !this.statusGapQueued) {
      const generation = this.state.generation;
      this.statusGapQueued = true;
      queueMicrotask(() => {
        this.statusGapQueued = false;
        if (this.current(generation)) void this.repairThreadStatuses();
      });
    }
    return { ...row, thread_status: status };
  }
  private publish(patch: Partial<ClientView>) {
    if(patch.sessions)patch.sessions=patch.sessions.map(row=>{
      const old=this.state.sessions.find(value=>value.id===row.id)?.thread_status;
      return this.mergeSummaryStatus(row, old);
    });
    if(patch.views)patch.views=Object.fromEntries(Object.entries(patch.views).map(([id,view])=>{
      const old=this.state.views[id];
      if (old === view) return [id, view];
      const summary=view.summary?this.mergeSummaryStatus(view.summary,old?.summary?.thread_status):view.summary;
      const threadId=view.target?.conversation_id??view.nodeConversationId;
      const offered=(view.threadStatus?.threadId===threadId?view.threadStatus:undefined)??(summary?.thread_status&&summary.thread_status.threadId===threadId?summary.thread_status:undefined);
      const threadStatus=offered?this.statusNotifications.snapshot(offered,old?.threadStatus?.threadId===threadId?old.threadStatus:undefined):undefined;
      const status = (threadStatus ?? summary?.thread_status)?.status.type;
      const background = view.closed || view.attachmentIntent === 'wanted' && (!view.background || view.observationState === 'following') ? undefined
        : view.background === 'unread' ? 'unread'
        : status === 'active' ? 'running'
        : view.background === 'running' && status ? 'unread' : view.background;
      return [id, { ...view, summary, threadStatus, background }];
    }));
    this.state = { ...this.state, ...patch };
    for (const listener of this.listeners) listener();
  }
  observeJobRows(id: string, rows: NonNullable<ViewSnapshot['jobs']>, current: () => boolean) {
    const known = this.state.views[id]?.jobPreview;
    if (!known || !current()) return;
    const jobPreview = retainJobProgress(known, rows);
    if (jobPreview !== known) this.setSession(id, { jobPreview });
  }
  private setSession(id: string, patch: Partial<Omit<SessionView, keyof LifecycleFacts | 'lifecycle'>> & { error?: string }) {
    const view = this.state.views[id] ?? { id, summary: this.state.sessions.find(row => row.id === id), ...emptyFacts };
    if ('snapshot' in patch) {
      const rows = patch.snapshot?.jobs;
      const known = view.jobPreview;
      patch.jobPreview = rows && known && patch.snapshot?.conversation_id === view.snapshot?.conversation_id
        ? retainJobProgress(rows, known) : rows;
    }
    const snapshot = patch.snapshot;
    const compactionNotices = snapshot && (snapshot.conversation_id !== view.snapshot?.conversation_id || snapshot.context !== view.snapshot?.context)
      ? observeCompactionNotices(view.compactionNotices, snapshot.conversation_id, snapshot.context ?? undefined) : view.compactionNotices;
    this.publish({ views: { ...this.state.views, [id]: { ...view, ...patch, compactionNotices } } });
  }
  /** One-way actor projection. Ordinary presentation writes cannot assign these facts. */
  private projectLifecycle(id: string, context: LifecycleContext, previous?: LifecycleContext) {
    const view = this.state.views[id] ?? { id, summary: this.state.sessions.find(row => row.id === id), ...emptyFacts };
    const facts = context.facts;
    const changedNode=previous&&facts.nodeId!==undefined&&previous.facts.nodeId!==undefined&&facts.nodeId!==previous.facts.nodeId;
    const opening = facts.attachment === 'attaching' && previous?.epoch !== context.epoch;
    const readingSelection = context.active?.command.observe && context.selection === previous?.selection && !facts.target;
    const browsing = facts.passiveHistory === 'observing' && previous?.facts.passiveHistory !== 'observing';
    const revoked = !!previous?.facts.attachmentObservation && facts.attachmentObservation !== previous.facts.attachmentObservation;
    const released = facts.attachmentIntent === 'released' && !facts.deleting
      && (context.active?.command.kind === 'release' || context.queue.some(op => op.command.kind === 'release'));
    const leavingHistory = (released || opening) && previous?.facts.passiveHistory;
    const readingBookmark = leavingHistory || released && revoked ? this.rememberHistory(id, view) : view.readingBookmark;
    if (revoked) this.retireObservationWork(id);
    const recent = opening ? this.recentHistory.get(id)?.preview : undefined;
    const display = readingSelection && recent && recent.conversationId === (view.summary?.thread_id ?? facts.nodeConversationId)
      && (!view.nodeId || !view.summary || view.nodeId === view.summary.active_node)
      ? { ...recent, history: { ...recent.history, loading: true, initialLoading: true, page: { ...recent.history.page, source_cut: undefined } } }
      : undefined;
    // After resume acknowledges, the last checkpoint lives in the preview
    // until its replacement arrives. Another disconnect can interrupt that handoff.
    const conversationId = view.snapshot?.conversation_id ?? view.preview?.conversationId;
    const retained = !changedNode && conversationId && conversationId === facts.nodeConversationId && view.history
      ? { conversationId, history: view.history, statuses: view.snapshot?.statuses ?? view.preview?.statuses } : undefined;
    const preview = readingSelection ? display : opening && previous?.facts.passiveHistory && view.preview?.conversationId === facts.nodeConversationId && !view.preview?.history.loading ? view.preview
      : recent && recent.conversationId === facts.nodeConversationId ? recent : retained;
    const tracePreview = opening && readingSelection && !changedNode && view.tracePreview
      ? { ...view.tracePreview, cache: { ...detachTraceTransport(view.tracePreview.cache), epoch: view.tracePreview.cache.epoch + 1 } }
      : undefined;
    const capacity = facts.passiveHistory === 'capacity' && !previous?.facts.passiveHistory;
    const retiredClaim = !!previous?.facts.target && !facts.target;
    const attached = context.attachmentResult && context.attachmentResult !== previous?.attachmentResult && facts.attachmentObservation;
    const result = context.attachmentResult;
    const readingHistory = attached && result && (view.snapshot?.conversation_id === result.target.conversation_id && view.history ? view.history
      : view.preview?.conversationId === result.target.conversation_id ? view.preview.history : undefined);
    const projection: SessionView = { ...view, ...facts, lifecycle: lifecycleAvailability(context),
      ...(facts.attachment === 'attached' && previous?.facts.attachment === 'resynchronizing'
        && this.subscriptions.get(id)?.phase === 'following' ? { observationState: 'following' as const } : {}),
      ...(revoked ? {
        history:view.history?.loading?{...view.history,loading:false}:view.history,
        trace: view.trace && detachTraceTransport(view.trace),
        turnOutline: view.turnOutline && { ...view.turnOutline, loading: false },
        turnNavigation: view.turnNavigation && { intent: view.turnNavigation.intent },
      } : {}),
      ...(released ? {
        readingBookmark, background: view.background ?? 'idle' as const,
        snapshot: undefined, checkpoint: undefined, history: undefined, cursor: undefined,
        observationState: undefined, jobPreview: undefined, preview: undefined,
        statisticsPreview: undefined, tracePreview: undefined, trace: undefined,
        turnOutline: undefined, turnNavigation: undefined,
      } : {}),
      ...(changedNode ? { readingBookmark: undefined, selectedInteraction: undefined, questionnaireDraftKeys: undefined, threadStatus: undefined, snapshot: undefined, checkpoint: undefined, jobPreview: undefined, cursor: undefined, history: undefined, trace: undefined, preview: undefined, statisticsPreview: undefined, tracePreview: undefined } : {}),
      ...(capacity && retained ? { preview: undefined } : {}),
      ...(browsing ? { closed: undefined, statisticsPreview: undefined } : {}),
      ...(facts.nodeConversationId && view.preview && facts.nodeConversationId !== view.preview.conversationId ? { preview: undefined } : {}),
      ...(opening ? { readingBookmark: changedNode ? undefined : readingBookmark, closed: undefined, modelIntent: undefined, cancellation: undefined, preview, statisticsPreview: retained ? view.statisticsPreview : undefined, tracePreview } : {}),
      ...(facts.attachmentIntent === 'released' ? { modelMutation: undefined, modelIntent: undefined, cancellation: undefined } : {}),
      ...(attached && result ? { threadStatus: undefined, snapshot: undefined, checkpoint: undefined, jobPreview: undefined, cursor: undefined, observationState: 'attached' as const,
        preview: view.preview?.conversationId === result.target.conversation_id ? view.preview : undefined, tracePreview: undefined,
        statisticsPreview: !changedNode && view.statisticsPreview?.conversationId === result.target.conversation_id ? view.statisticsPreview : attachedTotals(view, retained?.conversationId),
        history: readingHistory ? { ...readingHistory, loading: false, initialLoading: false, error: undefined } : undefined,
        turnOutline: undefined, turnNavigation: undefined } : {}),
    };
    if (context.deleted) {
      this.recentHistory.delete(id);
      this.retireAttachmentWork(id);
      const views = { ...this.state.views }; delete views[id];
      this.publish({ views, sessions: this.state.sessions.filter(row => row.id !== id) });
      this.deletionListeners.forEach(listener => listener(id));
      return;
    }
    this.publish({ views: { ...this.state.views, [id]: projection } });
    const coldIdentityEstablished = !!facts.nodeId && !!facts.nodeConversationId
      && !readingSelection && (opening || context.active?.command.observe && context.selection !== previous?.selection || facts.nodeId !== previous?.facts.nodeId || facts.nodeConversationId !== previous?.facts.nodeConversationId);
    // A reconnect already displays the last checkpoint. Refresh from the new
    // checkpoint unless capacity refusal leaves us with durable history only.
    if (browsing || capacity && (projection.readingBookmark?.message || retained)) {
      void this.cold.readHistoryPreview(id, undefined, this.recentHistory.get(id)?.preview.history.page.source_cut?.read.journal);
    } else if (coldIdentityEstablished && !retained && isDurableColdRead(projection)) {
      const conversation = facts.nodeConversationId;
      const status = conversation && (this.statusNotifications.latest(conversation) ?? projection.summary?.thread_status);
      const unloaded = !!status && status.threadId === conversation && status.status.type === 'notLoaded';
      void this.cold.previewOpening(id, context.active?.command.work, unloaded);
    }
    if (attached && result) {
      const status = this.state.views[id]?.threadStatus;
      if (status?.threadId !== result.target.conversation_id || status.runtimeIncarnation !== result.target.runtime_incarnation) {
        void this.readStatuses([result.target.conversation_id]);
      }
    }
    if (previous?.epoch !== context.epoch) this.catalog.epochChanged(id);
    if (retiredClaim || facts.deletionCommitted && facts.deletionCommitted !== previous?.facts.deletionCommitted) this.retireAttachmentWork(id);
    if (facts.deletionCommitted && facts.deletionCommitted !== previous?.facts.deletionCommitted) {
      this.recentHistory.delete(id);
      this.publish({ sessions: this.state.sessions.filter(row => row.id !== id) });
      this.deletionListeners.forEach(listener => listener(id));
      this.setSession(id, { snapshot: undefined });
    }
  }
  private readonly lifecycleAdmissions = new WeakSet<OperationAdmission>();
  private lifecyclePort(id: string): SessionLifecyclePort {
    const native = <T extends MethodResult['type']>(operation: Request1, expected: T, admission: OperationAdmission) => {
      this.lifecycleAdmissions.add(admission);
      return this.request(operation, expected, undefined, admission);
    };
    return {
      resolveNode: async (current, admission, browse) => {
        const result = await this.request({ method: 'session/read', params: { session_id: id, ...(browse && { browse }) } }, 'session', undefined, admission ?? current);
        if (result.session.id !== id) throw new Error('Mismatched Session identity.');
        const conversation = result.session.active_conversation_id;
        const status = this.statusNotifications.latest(conversation) ?? this.state.sessions.find(row => row.thread_id === conversation)?.thread_status;
        return { node: result.session.active_node, conversation, historyOwnership: requiresAttachment(status) ? undefined : result.idle_history_generation ?? undefined };
      },
      conversation: async (node, current) => {
        const { node: found } = await this.request({ method: 'session/node', params: { session_id: id, node_id: node } }, 'node', undefined, current);
        if (found.id !== node) throw new Error('Mismatched native Node identity.');
        return found.conversation_id;
      },
      admit: current => this.admitSessionOperation(id, current),
      attach: async (node_id, conversation, admission) => {
        const generation = this.state.generation;
        try { return await native({ method: 'thread/resume', params: { threadId: conversation } }, 'attached', admission); }
        catch (error) {
          if (!isOutcomeUncertain(error) || generation !== this.state.generation || this.state.connection !== 'connected') throw error;
          const status = await this.request({method:'session/attachmentStatus',params:{session_id:id}},'attachment_status',undefined,admission.current);
          if (!status.target || status.target.session_id !== id) throw error;
          const {node} = await this.request({method:'session/node',params:{session_id:id,node_id}},'node',undefined,admission.current);
          if (node.id !== node_id || node.conversation_id !== status.target.conversation_id) throw error;
          return {type:'attached' as const,target:status.target,configuration_revision:status.configuration_revision,attachment_kind:'writable' as const,observation_source:'live' as const};
        }
      },
      detach: async (target, admission) => {
        const detach = () => native({ method: 'session/detach', params: { target } }, 'detached', admission);
        try { await detach(); }
        catch (error) {
          if (!admission.current() || error instanceof RpcFailure && error.error.data?.kind === 'stale_attachment') throw error;
          const status = await this.request({ method: 'session/attachmentStatus', params: { session_id: id } }, 'attachment_status', undefined, admission.current);
          if (status.target && sameTarget(status.target, target)) await detach();
        }
      },
      switchNode: async (target, node_id, admission, branch) => {
        if (!branch) {
          if (!target) throw new Error('No attached node to switch.');
          return (await native({ method: 'session/switchNode', params: { target, node_id } }, 'session', admission)).session;
        }
        const result = await native({ method: 'session/submitBranch', params: branch.params }, 'branch_accepted', admission)
          .catch(async error => {
            if (!isOutcomeUncertain(error) || !admission.current()) throw error;
            const receipt = await this.branchReceipt(id, branch.params.correlation).catch(() => undefined);
            if (!receipt || !admission.current()) throw error;
            if (receipt.type === 'branch_receipt_missing') throw error;
            this.publish({ uncertain: this.state.uncertain.filter(item => item.branchCorrelation !== branch.params.correlation) });
            return receipt;
          });
        branch.accepted(result);
        return result.session;
      },
      delete: async (expected_target_revision, admission) => (await native({ method: 'session/delete', params: { session_id: id, expected_target_revision } }, 'deletion', admission)).result,
      recover: async admission => (await native({ method: 'session/recoverDeletion', params: { session_id: id } }, 'deletion', admission)).result,
      inspectDeletion: async current => (await this.request({ method: 'session/deletePreview', params: { session_id: id } }, 'deletion', undefined, current)).result,
      observeAttached: async (result, current, ready) => {
        if (!current()) return;
        const saved = this.state.views[id]?.readingBookmark;
        const bookmark = saved?.conversationId === result.target.conversation_id ? saved : undefined;
        this.setSession(id, { observationState: 'checkpointLoading' });
        let checkpoint: ViewCheckpoint;
        try {
          checkpoint = (await this.request({ method: 'session/checkpoint', params: { target: result.target, trace_records: [] } }, 'checkpoint', undefined, current)).checkpoint;
        } catch (error) {
          if (current() && retryableObservation(error)) this.observationUnavailable(id);
          throw error;
        }
        if (!current()) return;
        validateRootCheckpoint(result.target, checkpoint);
        const observed = checkpointSnapshot(checkpoint);
        const priorTrace = this.state.views[id]?.trace;
        const sameTraceConversation = !!priorTrace && (
          this.state.views[id]?.snapshot?.conversation_id === result.target.conversation_id
          || Object.values(priorTrace.readCuts ?? {}).some(cut => cut.conversation_id === result.target.conversation_id)
        );
        const offlineDetails = sameTraceConversation
          ? Object.entries(priorTrace.details).filter(([, entry]) => entry.errorKind === 'offline').map(([record]) => record)
          : [];
        const resumedTrace = sameTraceConversation && !observed.trace.records.length
          ? priorTrace
          : replaceTrace(observed.trace, priorTrace, checkpoint.read_cut);
        const baseTrace = { ...resumedTrace, fields: this.traces.rootFields(result.target) };
        const selected = sameTraceConversation ? priorTrace.selection?.id ?? priorTrace.pendingSelection : bookmark?.trace;
        const nextTrace = selected ? restoreTraceSelection(baseTrace, selected) : baseTrace;
        this.recentHistory.delete(id);
        this.setSession(id,{snapshot:observed,preview:undefined,statisticsPreview:undefined,checkpoint,cursor:checkpoint.cursor,observationState:'subscribePending',
          ...(this.state.views[id]?.modelMutation?.generation !== this.state.generation ? { modelMutation: undefined } : {}),
          history:refreshTranscript(this.state.views[id]?.history,observed.transcript),
          trace:this.traces.supersede(id,nextTrace)});
        if (!await this.subscribeView(result.target, checkpoint.cursor, current)) return;
        this.setSession(id, { observationState: 'following' });
        if (sameTraceConversation && (!observed.trace.records.length || observed.trace.read_cut?.through !== checkpoint.read_cut.through)) {
          this.traces.repairDomain(id);
        }
        this.reconcile(id); this.settleSubmissions(id);
        ready();
        if (bookmark?.message && !this.state.views[id]?.history?.window) {
          const owner = this.lifecycles.observe(id);
          void this.reading.navigateMessage(id, bookmark.message).then(() => {
            if (owner?.current() && this.state.views[id]?.readingBookmark === bookmark) {
              this.setSession(id, { readingBookmark: undefined });
            }
          });
        } else if (saved) this.setSession(id, { readingBookmark: undefined });
        for (const record of offlineDetails) void this.traces.loadTraceDetail(id, record, { force: true });
        void this.catalog.refreshDisplaySummary(id).catch(() => {});
      },
      refresh: () => this.refresh(id),
      classify: error => error instanceof RequestNotDispatched ? 'unsent' : isOutcomeUncertain(error) ? 'uncertain'
        : error instanceof RpcFailure && (error.error.data?.kind === 'residency_capacity' || error.error.data?.kind === 'attachment_capacity') ? 'capacity'
        : error instanceof RpcFailure && error.error.data?.kind === 'invalid_state' ? 'invalid-state'
        : error instanceof RpcFailure ? error.error.data?.kind === 'stale_attachment' ? 'stale-route' : 'refused' : 'local',
    };
  }
  private sessionAdmission?: SessionAdmissionOwner;
  setSessionAdmission(admit: SessionAdmission) {
    const owner: SessionAdmissionOwner = { admit };
    this.replaceSessionAdmission(owner);
    return () => { if (this.sessionAdmission === owner) this.replaceSessionAdmission(undefined); };
  }
  private replaceSessionAdmission(owner?: SessionAdmissionOwner) {
    this.sessionAdmission = owner;
    queueMicrotask(() => this.pipeline.pump());
  }
  async admitSessionOperation(id: string, current: () => boolean = () => true): Promise<false | OperationAdmission> {
    const generation = this.state.generation;
    const owner = this.sessionAdmission;
    const valid = () => current() && this.current(generation) && owner === this.sessionAdmission;
    if (!valid()) return false;
    if (!owner) throw new Error('No Web attachment admission owner.');
    const allowed = await owner.admit(id, valid);
    return allowed && valid() && { current: () => allowed.current() && valid(), validate: allowed.validate };
  }
  rememberSession(id: string) {
    if (this.state.views[id]) return;
    const summary = this.state.sessions.find(row => row.id === id);
    this.publish({ views: { ...this.state.views, [id]: { id, summary, ...emptyFacts } } });
  }
  private retireAuthority() {
    this.callbacks.retireAuthority();
    this.recentHistory.clear();
    this.attachmentIntakes.retireAll();
    for (const listener of [...this.authorityListeners]) listener();
    const sessions = Object.values(this.state.views).filter(view => view.deleting || view.error || view.modelMutation || view.cancellation)
      .map(({ id, error, modelMutation, cancellation, deleting, deletionCommitted }) => ({ id, error, modelMutation, cancellation,
        ...(deleting ? { deletion: deletionCommitted ?? 'uncertain' as const } : {}) }));
    const detached = [...(this.state.detached ?? [])];
    if (this.state.uncertain.length || sessions.length) detached.push({ authority: this.state.endpoint!, authorityId: this.state.authorityId, operations: this.state.uncertain, sessions });
    this.lifecycles.replaceAuthority(); this.reading.retireAuthority(); this.catalog.retireAuthority(); this.traces.retireAuthority();
    this.inputAcknowledgements.clear();
    this.statusNotifications.clear();
    this.publish({ threadStatusSynchronized:false, authorityId: undefined, views: {}, sessions: [], nextOffset: undefined, uncertain: [], interactionOperations: {}, detached,
      authorityRevision: (this.state.authorityRevision ?? 0) + 1 });
  }
  isSameAuthority(endpoint: string) { return !this.state.endpoint || new URL(endpoint).href === this.state.endpoint; }
  async connect(endpoint: string, token: string, transition: 'reconnect' | 'replace-authority' = 'reconnect', committed?: () => void, dial?: string, interrupted?: () => void) {
    const url = new URL(endpoint);
    if (!['ws:', 'wss:'].includes(url.protocol) || url.username || url.password || url.search || url.hash || url.pathname !== '/') {
      throw new Error('Use a ws:// or wss:// endpoint at / with no credentials, query, or fragment.');
    }
    if (!/^[A-Za-z0-9._~+/=-]{1,16384}$/.test(token)) throw new Error('Enter a valid App Server bearer token.');
    const replacing = !this.isSameAuthority(url.href);
    if (replacing && transition !== 'replace-authority') throw new Error('Different App Server authority requires explicit replacement.');
    if (replacing) this.admitAuthorityReplacement();
    const attempt = ++this.connectionAttempt;
    if (this.socket) this.endConnection('disconnected');
    const generation = this.state.generation;
    if (this.closing) await this.closing;
    if (generation !== this.state.generation || attempt !== this.connectionAttempt) return;
    if (replacing) {
      this.retireAuthority();
    }
    this.configurations.connect();
    this.sourceRepairs.connect();
    this.publish({ configuration: {}, configurationObservation: {}, sourceRepairs: {}, endpoint: url.href, dialOrigin: new URL(dial ?? url.href).origin, connection: transition === 'reconnect' ? 'reconnecting' : 'connecting', capabilities: undefined, error: undefined });
    committed?.();
    try {
      const socket = this.socketFactory(dial ?? url.href, ['rustx.app-server.v110', credentialSubprotocol(token)]);
      this.socket = socket;
      this.interrupted = interrupted;
      await new Promise<void>((resolve, reject) => {
        const fail = (message: string, retry = true) => {
          reject(new Error(message));
          this.lose(generation, retry, message);
        };
        const timer = setTimeout(() => fail('WebSocket connection timed out.'), this.timeoutMs);
        socket.onopen = () => { clearTimeout(timer); if (this.current(generation)) resolve(); else reject(new Error('Obsolete connection.')); };
        socket.onmessage = event => { if (this.current(generation)) this.receive(event.data, generation); };
        socket.onclose = event => {
          this.closedSockets.add(socket);
          clearTimeout(timer);
          fail('WebSocket closed. Check endpoint and transport token.', retryableClose(event.code));
        };
        socket.onerror = () => {
          // Browsers dispatch error just before close. Let close classify the policy code.
          if (socket.readyState === WebSocket.CLOSED) return;
          clearTimeout(timer);
          fail('WebSocket failed. Check endpoint and transport token.');
        };
      });
      const hello = await this.request({ method: 'initialize', params: {
        protocol_version: 110, client: { name: 'rustx-web-console', version: '0.1.0' },
        presentation: { images: true, questionnaires: true, reviews: true },
      } }, 'initialized');
      if (!this.current(generation)) return;
      if (!hello.authority_id || hello.protocol_version !== 110 || !hello.capabilities.multi_session || !hello.capabilities.headless_interactions || !hello.capabilities.shared_writable_clients) {
        throw new Error('Incompatible App Server protocol or capabilities. Protocol v110 with native multi-Session, headless interactions, and shared writable admission is required.');
      }
      if (this.state.authorityId && this.state.authorityId !== hello.authority_id) {
        try { this.admitAuthorityReplacement(); }
        catch (error) {
          this.publish({ sessions: [], authorityRevision: (this.state.authorityRevision ?? 0) + 1 });
          throw error;
        }
        this.retireAuthority();
      }
      this.publish({ authorityId: hello.authority_id });
      this.initialized = true;
      await this.callbacks.restoreProviders(this.providerRequest);
      if (!this.current(generation)) return;
      this.sourceRepairs.attribute(hello.authority_id);
      this.lifecycles.transport(generation, true);
      this.publish({ capabilities: hello.capabilities, connection: 'resynchronizing' });
      const statusEpoch = this.statusRepairEpoch;
      await this.catalog.list();
      if (!this.current(generation)) return;
      if (statusEpoch === this.statusRepairEpoch) {
        const interests = this.statusInterests();
        for (const row of this.state.sessions) if (row.thread_id) interests.delete(row.thread_id);
        await this.readStatuses([...interests]);
      }
      if (!this.current(generation)) return;
      this.publish({ connection: 'connected', ...(statusEpoch === this.statusRepairEpoch ? { threadStatusSynchronized: true } : {}) });
      for (const operation of this.state.uncertain) {
        if (operation.sessionId && operation.inputId) this.repairInputReceipts(operation.sessionId);
        if (operation.sessionId && operation.forkCorrelation) {
          const fork = await this.forkReceipt(operation.sessionId, operation.forkCorrelation);
          if (!this.current(generation)) return;
          if (fork) void this.listSessions().catch(() => {});
        }
        if (!operation.sessionId || !operation.branchCorrelation) continue;
        const id = operation.sessionId;
        const receipt = await this.branchReceipt(id, operation.branchCorrelation).catch(() => undefined);
        if (!this.current(generation)) return;
        if (receipt?.type === 'branch_accepted') {
          this.publish({ uncertain: this.state.uncertain.filter(item => item !== operation) });
          if (this.state.views[id]?.lifecycle && !this.state.views[id]?.closed) {
            void this.attach(id, receipt.session.active_node).catch(() => {});
          }
        }
      }
      this.lifecycles.reconnect();
      for (const view of Object.values(this.state.views)) {
        if (view.attachmentIntent !== 'wanted') continue;
        if (view.passiveHistory === 'observing') {
          void this.browseHistory(view.id, () => this.current(generation)).catch(() => {});
        } else if (view.passiveHistory === 'capacity' && !view.preview) {
          void this.cold.readHistoryPreview(view.id);
        }
      }
    } catch (error) {
      if (!this.current(generation)) return;
      const incompatible = (error instanceof RpcFailure && error.error.data?.kind === 'unsupported_version') || String(error).includes('Incompatible');
      this.lose(generation);
      this.publish({ connection: incompatible ? 'incompatible' : 'error', error: String(error) });
      throw error;
    }
  }
  /** Side-effect-free policy, called immediately before fencing with no intervening await.
   * One replacement detaches at most one authority batch. pump transmits at most
   * fifty requests across bounded lanes; only sent mutations become uncertain, each exactly once.
   * request admission already bounds uncertain + pending to 64 for mutations.
   * Reserve Session rows for pending continuations too, including unsent work.
   */
  private admitAuthorityReplacement() {
    const views = Object.values(this.state.views);
    if ((this.state.detached?.length ?? 0) >= 8) throw new Error('Review and acknowledge detached authority diagnostics before replacing another App Server.');
    const sessions = new Set(views.filter(view => view.deleting || view.error || view.modelMutation || view.cancellation).map(view => view.id));
    for (const id of this.pipeline.sessions()) sessions.add(id);
    if (sessions.size > 64) throw new Error('Too many unresolved Session diagnostics. Review the current authority before replacing it.');
  }
  private current(generation: number) { return generation === this.state.generation && !!this.socket; }
  /** Explicit transport loss only; never dispatches semantic cancellation or unload. */
  private closing?: Promise<void>;
  private interrupted?: () => void;
  private connectionAttempt = 0;
  private closedSockets = new WeakSet<Socket>();
  disconnect() { ++this.connectionAttempt; this.endConnection('disconnected'); return this.closing; }
  acknowledgeDetached(index: number) { this.publish({ detached: this.state.detached?.filter((_, at) => at !== index) }); }
  /** Browser evidence only. No native settlement, deletion notification or RPC. */
  acknowledgeSessionDiagnostic(id: string) {
    if (this.socket || this.pipeline.size) throw new Error('Disconnect before acknowledging current Session evidence.');
    const view = this.state.views[id];
    if (!view || !(view.deleting || view.error || view.modelMutation || view.cancellation)) return;
    this.lifecycles.forget(id);
    const views = { ...this.state.views }; delete views[id];
    this.publish({ views });
  }
  private lose(generation: number, transient = false, error?: string) {
    if (!this.current(generation)) return;
    const attempt = this.connectionAttempt;
    const interrupted = this.interrupted;
    const connection = error && !this.initialized ? 'error' : 'stale';
    const awaitingClose = this.socket && this.socket.readyState >= WebSocket.CLOSING && !this.closedSockets.has(this.socket);
    const retry = () => {
      if (transient && attempt === this.connectionAttempt) interrupted?.();
    };
    this.endConnection(connection, awaitingClose ? retry : undefined);
    if (error) this.publish({ error });
    if (!awaitingClose) retry();
  }
  private endConnection(connection: ConnectionState, retryAfterClose?: () => void) {
    const oldSocket = this.socket;
    this.socket = undefined;
    this.interrupted = undefined;
    this.initialized = false;
    this.callbacks.clear();
    this.sourceRepairs.disconnect();
    const uncertain = [...this.state.uncertain];
    uncertain.push(...this.pipeline.disconnect(this.state.generation));
    this.models.disconnect();
    this.uploads.retireAll();
    for (const chain of this.subscriptions.values()) chain.retire(); this.subscriptions.clear();
    this.toolCatalog.invalidate();
    this.refreshes.clear(); this.traces.disconnect(); this.reading.disconnect();
    const operations = { ...this.state.interactionOperations };
    for (const [key, operation] of Object.entries(operations)) operations[key] = {...operation,status:'uncertain'};
    for (const item of uncertain) if (item.interactionKey) operations[item.interactionKey] = { sessionId: item.sessionId!, status: 'uncertain' };
    this.lifecycles.transport(this.state.generation + 1, false);
    this.statusRepair = undefined;
    ++this.statusRepairEpoch;
    this.statusNotifications.clear();
    this.publish({ sessions:this.state.sessions.map(row=>({...row,thread_status:undefined})), threadStatusSynchronized:false, connection, generation: this.state.generation + 1, uncertain, interactionOperations: operations,
      views: Object.fromEntries(Object.entries(this.state.views).map(([id, view]) => [id, {
        ...view,threadStatus:undefined,summary:view.summary&&{...view.summary,thread_status:undefined},modelIntent:undefined,history:view.history,
        preview: view.preview?.history.loading ? { ...view.preview, history: { ...view.preview.history, loading: false, initialLoading: false } } : view.preview,
        trace: view.trace ? detachTraceTransport(view.trace) : undefined,
        tracePreview: view.tracePreview ? { ...view.tracePreview, cache: detachTraceTransport(view.tracePreview.cache) } : undefined,
        turnOutline: undefined, turnNavigation: undefined, submissions: undefined, sendingSubmissions: undefined, inboundRequests: undefined,
      }])),
    });
    if (oldSocket && !this.closedSockets.has(oldSocket)) {
      const previousClose = oldSocket.onclose;
      this.closing = new Promise<void>((resolve, reject) => {
        const deadline = setTimeout(() => {
          oldSocket.onclose = previousClose;
          if (oldSocket.readyState !== WebSocket.CLOSED) {
            reject(new Error('Previous WebSocket did not close. Reload before reconnecting.'));
            return;
          }
          resolve();
          retryAfterClose?.();
        }, this.timeoutMs);
        oldSocket.onclose = event => {
          clearTimeout(deadline);
          oldSocket.onclose = previousClose;
          this.closedSockets.add(oldSocket);
          previousClose?.(event);
          resolve();
          if (retryableClose(event.code)) retryAfterClose?.();
        };
        if (oldSocket.readyState < WebSocket.CLOSING) oldSocket.close();
      });
      void this.closing.catch(() => {});
    }
  }
  private receive(data: unknown, generation: number) {
    if (typeof data !== 'string' || data.length > 1_048_576 || new TextEncoder().encode(data).length > 1_048_576) { this.lose(generation); return; }
    let parsed: unknown;
    try {
      parsed = JSON.parse(data);
      const result = parsed && typeof parsed === 'object' && !Array.isArray(parsed) ? (parsed as { result?: { type?: string } }).result : undefined;
      if (result?.type === 'schedule_catalog' || result?.type === 'schedule' || result?.type === 'schedule_command') parsed = parseTransportJson(data);
    } catch {
      this.lose(generation); return;
    }
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
      this.lose(generation); return;
    }
    try {
      if (this.callbacks.receive(parsed)) return;
    } catch {
      this.lose(generation);
      return;
    }
    const value = parsed as Response | Notification;
    if (value.jsonrpc !== '2.0') { this.lose(generation); return; }
    if ('result' in value || 'error' in value || 'id' in value) { this.pipeline.response(value as Response, generation); return; }
    if (value.method === 'command/exec/outputDelta' || value.method === 'fs/changed') return;
    if(value.method==='thread/status/changed'){this.observeThreadStatuses([value.params]);return;}
    if(value.method==='thread/status/resyncRequired'){void this.repairThreadStatuses();return;}
    if (value.method === 'configuration/changed') { this.configurations.changed(value.params.application, generation); return; }
    if (value.method === 'configuration/sourceRepairChanged') {
      this.toolCatalog.invalidate();
      const { target } = value.params;
      if (target?.kind !== 'user' && (target?.kind !== 'workspace' || typeof target.directory !== 'string')) { this.lose(generation); return; }
      const receipt = value.params.receipt ?? undefined;
      const sequence = value.params.sequence;
      if (typeof sequence !== 'string' || !/^\d+$/.test(sequence)) { this.lose(generation); return; }
      this.sourceRepairs.notice(target, receipt, sequence, this.initialized ? this.state.authorityId : undefined);
      return;
    }
    if (value.method === 'schedule/changed') { for (const listener of this.scheduleListeners) listener(); return; }
    if (value.method === 'session/ownershipRetired') return;
    if (value.method === 'session/summaryInvalidated') {
      const sessionId = value.params?.session_id;
      if (typeof sessionId !== 'string' || typeof value.params.catalog_changed !== 'boolean') { this.lose(generation); return; }
      this.catalog.invalidateSummary(sessionId, generation);
      if (value.params.catalog_changed) this.catalog.invalidateCatalog(generation);
      return;
    }
    if (value.method === 'auxiliary/segment') {
      const { target, registration_id, segment } = value.params;
      const chain = this.subscriptions.get(target.session_id);
      if (this.hasAuxiliaryAuthority(target.session_id) && chain?.follows(registration_id) && sameTarget(chain.target, target)) this.auxiliary.segment(target, segment);
      return;
    }
    if (!['session/view', 'session/delta', 'session/observationUnavailable', 'session/closed'].includes(value.method) || !value.params?.target) {
      this.lose(generation); return;
    }
    const target = value.params.target;
    const view = this.state.views[target.session_id];

    if (!sameTarget(view?.target, target)) return;
    if (value.method === 'session/closed') {
      this.lifecycles.event(target.session_id, { type: 'ROUTE_CLOSED', target });
    } else {
      const observation = this.lifecycles.observe(target.session_id);
      if (!observation || !sameTarget(observation.target, target)) return;
      const { proof } = observation;
      const chain = this.subscriptions.get(target.session_id);
      if (!chain || !chain.follows(value.params.registration_id)) return;
      if (value.method === 'session/delta') {
        chain.deliverDelta(
          value.params.registration_id,
          value.params.delta,
          view.checkpoint,
          checkpoint => {
            this.applyObservation(target.session_id, checkpoint, chain.journalThrough);
          },
          () => {
            if (!observation.current() || this.subscriptions.get(target.session_id) !== chain) return;
            this.observationUnavailable(target.session_id);
            this.lifecycles.event(target.session_id, {
              type: 'OBSERVATION', proof, status: 'stale', error: 'Session delta gap or invalid patch; resynchronizing.',
            });
          },
        );
        return;
      }
      try {
        if (value.method === 'session/observationUnavailable') throw new Error(value.params.message);
        chain.deliver(value.params.registration_id, value.params.view, checkpoint => {
          this.applyObservation(target.session_id, checkpoint, chain.journalThrough);
        });
      } catch (error) {
        if (!observation.current() || this.subscriptions.get(target.session_id) !== chain) return;
        this.observationUnavailable(target.session_id);
        this.lifecycles.event(target.session_id, {
          type: 'OBSERVATION', proof, status: 'stale', error: String(error).slice(0, 512),
        });
      }
    }
  }

  private async subscribeView(target: AttachmentTarget, after_cursor: string, current: () => boolean) {
    const id = target.session_id;
    const previous = this.subscriptions.get(id);
    const subscription = new ViewSubscription(target, after_cursor);
    this.subscriptions.set(id, subscription);
    try {
      await this.request({method: 'session/subscribe', params: {target, after_cursor}}, 'subscribed',
        receipt => subscription.accept(receipt), current);
    } catch (error) {
      if (!current() || this.subscriptions.get(id) !== subscription) return false;
      if (retryableObservation(error)) this.observationUnavailable(id);
      throw error;
    }
    if (!current() || this.subscriptions.get(id) !== subscription) return false;
    if (subscription.phase === 'unavailable') throw new Error(this.state.views[id]?.error ?? 'Observation unavailable.');
    if (subscription.phase !== 'following') throw new Error('Subscription receipt does not match this view.');
    this.cancelObservationRetry(id);
    const known = this.state.views[id]?.settings;
    if (!previous || !sameTarget(previous.target, target) || !known) {
      void this.reads.readSettings(id, current).then(({ settings }) => {
        if (!current()) return;
        this.setSession(id, { settings });
        this.sourceRepairs.visit(settings.cwd);
      }).catch(error => { if (current()) this.setSession(id, { error: String(error) }); });
    } else if (!previous.registrationId) this.sourceRepairs.visit(known.cwd);
    return true;
  }

  private applyObservation(id: string, checkpoint: ViewCheckpoint, journalThrough: bigint) {
    const view = this.state.views[id];
    if (!view?.snapshot) return;
    const previousSnapshot = view.snapshot;
    const next = checkpoint.snapshot;
    for (const field of Object.keys(next) as (keyof ViewSnapshot)[]) {
      if (dequal(next[field], previousSnapshot[field])) Object.assign(next, {[field]: previousSnapshot[field]});
    }
    if (view.checkpoint) {
      if (dequal(checkpoint.content, view.checkpoint.content)) checkpoint.content = view.checkpoint.content;
      if (dequal(checkpoint.collections, view.checkpoint.collections)) checkpoint.collections = view.checkpoint.collections;
    }
    const snapshot = checkpointSnapshot(checkpoint, previousSnapshot);
    observeRetrySchedules(view.snapshot.transcript, snapshot.transcript, performance.now(), journalThrough);
    const previous = view.checkpoint?.read_cut;
    const { read_cut: cut } = checkpoint;
    const trace = view.trace && snapshot.trace === previousSnapshot.trace && !snapshot.trace_updates?.length
      ? view.trace : refreshTrace(view.trace, snapshot.trace, snapshot.trace_updates, cut);
    this.setSession(id, {
      snapshot, checkpoint, cursor: checkpoint.cursor,
      trace: trace.epoch === view.trace?.epoch ? trace : this.traces.supersede(id, trace),
      history: snapshot.transcript === previousSnapshot.transcript ? view.history : refreshTranscript(view.history, snapshot.transcript),
    });
    this.reconcile(id);
    this.settleSubmissions(id);
    if (previous?.through !== cut.through && snapshot.trace.read_cut?.through !== cut.through) this.traces.repairDomain(id);
    if (snapshot.transcript !== previousSnapshot.transcript) {
      void this.catalog.refreshDisplaySummary(id);
      void this.reading.refreshTranscriptDomain(id);
    }
  }

  /** Bounded native Session, model, settings and content reads. */
  readonly reads = new SessionReads((...args) => this.request(...args));
  private readonly configurations = new ConfigurationObservations({
    request: (...args) => this.request(...args),
    state: () => this.state,
    current: generation => this.current(generation),
    publish: patch => this.publish(patch),
  });
  private readonly reading = new ReadingNavigation({
    coldScope: id => this.cold.scope(id),
    admit: (id, current) => this.admitSessionOperation(id, current),
    request: (...args) => this.request(...args),
    state: () => this.state,
    setSession: (id, patch) => this.setSession(id, patch),
    observe: id => this.lifecycles.observe(id),
    epoch: id => this.lifecycles.epoch(id),
  });
  private readonly cold = new ColdReads({
    request: (...args) => this.request(...args),
    state: () => this.state,
    current: generation => this.current(generation),
    epoch: id => this.lifecycles.epoch(id),
    admit: (id, current) => this.admitSessionOperation(id, current),
    readSettings: (id, current) => this.reads.readSettings(id, current),
    setSession: (id, patch) => this.setSession(id, patch),
  });
  private readonly traces = new TraceReads({
    request: (...args) => this.request(...args),
    state: () => this.state,
    setSession: (id, patch) => this.setSession(id, patch),
    observe: id => this.lifecycles.observe(id),
    admit: (id, current) => this.admitSessionOperation(id, current),
    coldScope: (id, admitted) => this.cold.scope(id, admitted),
  });
  loadEarlierTrace(id: string, gapBefore?: string) { return this.traces.loadEarlierTrace(id, false, gapBefore); }
  loadInitialTrace(id: string) { return this.traces.loadInitialTrace(id); }
  loadLineageTrace(id: string) { return this.traces.loadLineageTrace(id); }
  locateToolTrace(id: string, locator: TraceToolLocator) { return this.traces.locateToolTrace(id, locator); }
  returnToLatestTrace(id: string) { return this.traces.returnToLatestTrace(id); }
  selectTrace(id: string, record?: string) { this.traces.selectTrace(id, record); }
  searchTrace(id: string, query: string, before: string | null, current: () => boolean) { return this.traces.search(id, query, before, current); }
  readTraceLive(...args: Parameters<TraceReads['readLive']>) { return this.traces.readLive(...args); }
  loadTraceDetail(id: string, record: string, options?: LoadTraceDetailOptions) { return this.traces.loadTraceDetail(id, record, options); }
  projections(id: string, after?: string) { return this.traces.projections(id, after); }
  private readonly controls = new SessionControls({
    hasPendingInteractions: id => this.pendingInteractions(id).length > 0,
    request: (...args) => this.request(...args),
    state: () => this.state,
    current: generation => this.current(generation),
    controlReady: () => this.initialized && this.state.connection === 'connected',
    setSession: (id, patch) => this.setSession(id, patch),
    publish: patch => this.publish(patch),
    target: id => this.target(id),
    observe: id => this.lifecycles.observe(id),
    observes: (id, admission) => this.lifecycles.observes(id, admission),
    observesAttachment: (id, admission) => this.isAttachmentObservationCurrent(id, admission),
    observationPhase: id => this.subscriptions.get(id)?.phase,
    refresh: id => this.refresh(id),
  });
  goalObjective(id: string, expected: GoalRef) { return this.controls.goalObjective(id, expected); }
  createGoal(id: string, objective: string) { return this.controls.createGoal(id, objective); }
  controlGoal(id: string, expected: GoalRef, mutation: GoalMutation) { return this.controls.controlGoal(id, expected, mutation); }
  editInbound(id: string, expected: PendingInboundRef, text: string) { return this.controls.editInbound(id, expected, text); }
  steerInbound(id: string, expected?: PendingInboundRef) { return this.controls.steerInbound(id, expected); }
  removeInbound(id: string, expected: PendingInboundRef) { return this.controls.removeInbound(id, expected); }
  /** Claims the local gesture synchronously. Native maintenance owns admission. */
  compact(id: string, consume?: () => void) { return this.controls.compact(id, consume); }
  cancellationTarget(id: string) { return this.controls.cancellationTarget(id); }
  cancelTurn(expected: CancellationTarget) { return this.controls.cancelTurn(expected); }
  private readonly models = new ModelSelection({
    request: (...args) => this.request(...args),
    state: () => this.state,
    current: generation => this.current(generation),
    setSession: (id, patch) => this.setSession(id, patch),
    target: id => this.target(id),
    observe: id => this.lifecycles.observe(id),
    epoch: id => this.lifecycles.epoch(id),
    waitForAttachment: (id, current) => this.waitForAttachment(id, current),
    refresh: id => this.refresh(id),
    modelRead: (target, current) => this.reads.modelRead(target, current),
  });
  prepareAgentModel(id: string, config: SessionModelConfig) { return this.models.prepareAgentModel(id, config); }
  setAgentModel(id: string, config: SessionModelConfig, recoverCarriedAuxiliary = false) { return this.models.setAgentModel(id, config, recoverCarriedAuxiliary); }
  repairAgentModel(id: string) { return this.models.repairAgentModel(id); }
  private readonly interactions = new Interactions({
    request: (...args) => this.request(...args),
    callbacks: this.callbacks,
    state: () => this.state,
    current: generation => this.current(generation),
    publish: patch => this.publish(patch),
    target: id => this.target(id),
    observe: id => this.lifecycles.observe(id),
    setSession: (id, patch) => this.setSession(id, patch),
  });
  pendingInteractions(id: string) { return this.interactions.pendingInteractions(id); }
  interactionBody(id: string, header: ViewInteractionHeader) { return this.interactions.interactionBody(id, header); }
  selectInteraction(id: string, selectedInteraction: InteractionRef) { this.setSession(id, { selectedInteraction }); }
  loadInteractionBody(id: string, header: ViewInteractionHeader) { return this.interactions.loadInteractionBody(id, header); }
  nextApprovalPage(...args: Parameters<Interactions['nextApprovalPage']>) { return this.interactions.nextApprovalPage(...args); }
  answer(id: string, interaction: InteractionRef, response?: InteractionResponse) { return this.interactions.answer(id, interaction, response); }
  private readonly uploads = new SessionUploads({
    request: (...args) => this.request(...args),
    state: () => this.state,
    current: generation => this.current(generation),
    publish: patch => this.publish(patch),
    target: id => this.target(id),
    controls: (id, admission) => this.isAttachmentControlCurrent(id, admission),
    carrier: (...args) => this.uploadCarrier(...args),
  });
  uploadStatus(id: string, operationId: string) { return this.uploads.uploadStatus(id, operationId); }
  async upload(id: string, files: readonly File[], evidence?: { current: () => boolean; acknowledged: (files: UploadedFile[]) => void }, operationId?: string) {
    const settled = this.holdDelivery(this.target(id));
    try { return await this.uploads.upload(id, files, evidence, operationId); }
    finally { settled(); }
  }
  uploadAttachmentMetadata(id: string, key: UploadAttachmentKey) { return this.uploads.lookupAttachment(id, key); }
  /** A new navigation or an explicit reload retires the previous jump's landing. */
  invalidateReading(id: string) { return this.reading.invalidateReading(id); }
  refreshTurns(id: string) { return this.reading.refreshTurns(id); }
  readTurns(id: string, offset?: number, userCurrent?: () => boolean) { return this.reading.readTurns(id, offset, userCurrent); }
  previewTurns(id: string, offset: number, current: () => boolean) { return this.reading.previewTurns(id, offset, current); }
  navigateTurn(id: string, selection: TurnSelection, userCurrent?: () => boolean) { return this.reading.navigateTurn(id, selection, userCurrent); }
  navigateMessage(id: string, messageId: string, userCurrent?: () => boolean) { return this.reading.navigateMessage(id, messageId, userCurrent); }
  returnToLatest(id: string) {
    const view = this.state.views[id];
    if (!view?.passiveHistory) return this.reading.returnToLatest(id);
    this.invalidateReading(id);
    if (view.turnOutline?.paging.type === 'page') void this.readTurns(id);
    const preview = view.preview;
    if (!preview?.history.window) return;
    if (preview.tail) {
      this.setSession(id, { readingBookmark: undefined, preview: { ...preview, tail: undefined, history: replaceTranscript(preview.tail, preview.history) } });
      return;
    }
    if (preview.history.initialLoading) return;
    this.setSession(id, {
      readingBookmark: undefined,
      preview: { ...preview, history: { ...preview.history, epoch: preview.history.epoch + 1, loading: true, initialLoading: true } },
    });
    return this.cold.readHistoryPreview(id);
  }
  loadLater(id: string) { return this.reading.loadLater(id); }
  loadEarlier(id: string) { return this.reading.loadEarlier(id); }
  loadInitialHistory(id: string) { return this.reading.loadInitialHistory(id); }
  searchDestination(...args: Parameters<ColdReads['searchDestination']>) { return this.cold.searchDestination(...args); }
  loadLaterPreview(id: string) { return this.cold.loadLaterPreview(id); }
  loadEarlierPreview(id: string) { return this.cold.loadEarlierPreview(id); }
  loadHistoryStatistics(id: string) { return this.cold.loadStatistics(id); }
  private readonly catalog = new SessionCatalog({
    request: async (...args) => {
      const epoch=this.statusRepairEpoch,cut=this.statusNotifications.checkpoint();
      const result=await this.request(...args);
      const response:MethodResult=result;
      if(response.type==='sessions')for(const row of response.sessions){this.statusSnapshotCut.set(row,cut);if(row.thread_status)this.statusSnapshotEpoch.set(row.thread_status,epoch);}
      if(response.type==='session_summary'){this.statusSnapshotCut.set(response.summary,cut);if(response.summary.thread_status)this.statusSnapshotEpoch.set(response.summary.thread_status,epoch);}
      return result;
    },
    state: () => this.state,
    current: generation => this.current(generation),
    epoch: id => this.lifecycles.epoch(id),
    publish: patch => this.publishThreadStatuses(patch),
  });
  searchMessages(params: Extract<Request1, { method: 'session/searchMessages' }>['params'], signal?: AbortSignal) {
    return this.request({ method: 'session/searchMessages', params }, 'session_search_messages', undefined, undefined, signal);
  }
  async listSessions(offset?: number, query?: string, current?: () => boolean) {
    await this.catalog.list(offset, query, current);
  }
  private observeThreadStatuses(entries: readonly ThreadStatusEntry[], missing = new Set<string>()) {
    const updates = new Map<string, ThreadStatusEntry>();
    for (const entry of entries) {
      if (!this.statusNotifications.observe(entry)) continue;
      this.statusSnapshotEpoch.set(entry, this.statusRepairEpoch);
      updates.set(entry.threadId, entry);
    }
    for (const id of missing) this.revokeStatusProof(id, this.state.sessions.find(row => row.thread_id === id)?.thread_status);
    if (!updates.size && !missing.size) return;
    const status = (id: string | undefined, current?: ThreadStatusEntry | null) => {
      if (!id || missing.has(id)) return;
      const entry = updates.get(id);
      return entry ? newerThreadStatus(current ?? undefined, entry) : current ?? undefined;
    };
    let changed = false;
    const summary = (row: SessionSummary) => {
      if (!row.thread_id || !updates.has(row.thread_id) && !missing.has(row.thread_id)) return row;
      const next = status(row.thread_id, row.thread_status);
      if (next === row.thread_status) return row;
      changed = true;
      return { ...row, thread_status: next };
    };
    const sessions = this.state.sessions.map(summary);
    const views = Object.fromEntries(Object.entries(this.state.views).map(([id, view]) => {
      const row = view.summary && summary(view.summary);
      const threadStatus = status(view.target?.conversation_id ?? view.nodeConversationId, view.threadStatus);
      if (row === view.summary && threadStatus === view.threadStatus) return [id, view];
      changed = true;
      return [id, { ...view, summary: row, threadStatus }];
    }));
    if (changed) this.publishThreadStatuses({ sessions, views });
  }
  private publishThreadStatuses(patch: Pick<ClientView, 'sessions' | 'views'>) {
    const previous = this.state.views;
    this.publish(patch);
    if (this.state.connection !== 'connected') return;
    for (const view of Object.values(this.state.views)) {
      if (view.passiveHistory === 'observing' && view.threadStatus !== previous[view.id]?.threadStatus && requiresAttachment(view.threadStatus)) {
        void this.ensureAttached(view.id, () => true).catch(() => {});
      }
    }
  }
  private statusInterests() {
    const ids = new Set<string>();
    for (const row of this.state.sessions) if (row.thread_id) ids.add(row.thread_id);
    for (const view of Object.values(this.state.views)) {
      const branch = view.target?.conversation_id ?? view.nodeConversationId;
      if (branch) ids.add(branch);
      if (view.summary?.thread_id) ids.add(view.summary.thread_id);
    }
    return ids;
  }
  private async readStatuses(ids: string[]) {
    const generation = this.state.generation, epoch = this.statusRepairEpoch;
    for (let offset = 0; offset < ids.length; offset += statusPageSize) {
      const threadIds = ids.slice(offset, offset + statusPageSize);
      const cut = this.statusNotifications.checkpoint();
      const page: readonly (ThreadStatusEntry | null)[] = await this.request({ method: 'thread/status/read', params: { threadIds } }, 'thread_statuses')
        .then(result => statusPage(threadIds, result.data)).catch(() => []);
      if (!this.current(generation) || epoch !== this.statusRepairEpoch) return;
      const missing = new Set(threadIds.filter((id, i) => !page[i] && !this.threadStatusSince(id, cut)));
      this.observeThreadStatuses(page.filter(entry => entry !== null), missing);
    }
  }
  private revokeStatusProof(threadId:string,previous?:ThreadStatusEntry|null):void {
    this.statusNotifications.forget(threadId,previous);
    for(const view of Object.values(this.state.views)){
      this.statusNotifications.forget(threadId,view.threadStatus);
      this.statusNotifications.forget(threadId,view.summary?.thread_status);
    }
  }
  private statusRepair?:Promise<void>;
  private statusRepairEpoch = 0;
  private repairThreadStatuses():Promise<void> {
    ++this.statusRepairEpoch;
    this.statusNotifications.clear();
    this.publish({
      threadStatusSynchronized: false,
      sessions: this.state.sessions.map(row => ({ ...row, thread_status: undefined })),
      views: Object.fromEntries(Object.entries(this.state.views).map(([id, view]) => [id, {
        ...view, threadStatus: undefined, summary: view.summary && { ...view.summary, thread_status: undefined },
      }])),
    });
    if (this.statusRepair) return this.statusRepair;
    const generation = this.state.generation;
    const work=(async()=>{
      let repaired: number;
      do {
        repaired = this.statusRepairEpoch;
        const ids = this.statusInterests();
        if (ids.size) await this.readStatuses([...ids]);
        else await this.catalog.list().catch(() => {});
      } while(this.current(generation) && repaired !== this.statusRepairEpoch);
      if(this.current(generation))this.publish({threadStatusSynchronized:true});
    })().catch(()=>{}).finally(()=>{if(this.statusRepair===work)this.statusRepair=undefined;});
    this.statusRepair=work;return work;
  }
  readSessionSummary(id: string) { return this.catalog.readSummary(id); }
  renameSession(id: string, name: string) { return this.catalog.rename(id, name); }
  private exports = new SessionExportController(async id => {
    const endpoint = this.state.dialOrigin;
    const generation = this.state.generation;
    if (!endpoint) throw new Error('No App Server connected');
    const { download } = await this.request({ method: 'session/exportPrepare', params: { session_id: id } }, 'session_archive');
    if (!this.current(generation)) throw new Error('Archive preparation belongs to a disconnected App Server');
    return { download, endpoint };
  });
  exportSession(id: string): Promise<void> { return this.exports.download(id); }

  async deleteSession(id: string, expectedRevision: string) {
    const result = await this.lifecycles.command(id, { kind: 'delete', revision: expectedRevision, current: () => true });
    await this.catalog.list(); return result;
  }
  async recoverSessionDeletion(id: string) {
    const result = await this.lifecycles.command(id, { kind: 'recover', current: () => true });
    await this.catalog.list(); return result;
  }
  private deletionListeners = new Set<(id: string) => void>();
  subscribeSessionDeletion = (listener: (id: string) => void) => {
    this.deletionListeners.add(listener);
    return () => { this.deletionListeners.delete(listener); };
  };
  /** Wait for admitted work without manufacturing another Open. */
  async waitForAttachment(id: string, current: () => boolean): Promise<void> {
    await this.lifecycles.waitForOpen(id);
    if (!current() || !this.lifecycles.controls(id, this.state.views[id]?.attachmentObservation)) throw new Error(this.state.views[id]?.error ?? 'Conversation connection changed. Your input was not sent.');
  }
  /** Publication may follow an admitted current-carrier Open, never create one. */
  isAttachmentPreparing(id: string) { return this.lifecycles.opening(id, this.state.generation); }
  async retryInitialization(id: string, navigationCurrent: () => boolean = () => true) {
    const generation = this.state.generation;
    const current = () => navigationCurrent() && this.state.connection === 'connected' && this.state.generation === generation;
    const admission = await this.admitSessionOperation(id, current);
    if (!admission || !current()) throw new RequestNotDispatched('Workspace authority changed before initialization retry.');
    await this.request({ method: 'session/retryInitialization', params: { session_id: id, node_id: null } }, 'initialization_retry_accepted', undefined, admission);
  }
  async browseHistory(id: string, current: () => boolean, attached?: (target: AttachmentTarget) => void): Promise<boolean> {
    if (!current()) return false;
    await this.lifecycles.command(id, { kind: 'open', observe: true, current, attached });
    if (!current() || this.state.views[id]?.passiveHistory !== 'observing') return false;
    if (!this.state.sessions.some(row => row.id === id)) void this.catalog.refreshDisplaySummary(id);
    return true;
  }
  async ensureAttached(id: string, current: () => boolean): Promise<void> {
    const generation = this.state.generation, owner = this.sessionAdmission;
    const initial = this.state.views[id];
    let epoch = this.lifecycles.epoch(id);
    if (!initial || epoch === undefined || !owner) throw new RequestNotDispatched('Session selection changed.');
    const scope = () => {
      const view = this.state.views[id];
      return current() && this.current(generation) && this.sessionAdmission === owner && this.lifecycles.epoch(id) === epoch
        && view?.attachmentIntent === 'wanted' && !view.deleting && view.attachmentIntentRevision === initial.attachmentIntentRevision
        && (!initial.nodeId || view.nodeId === initial.nodeId)
        && (!initial.nodeConversationId || view.nodeConversationId === initial.nodeConversationId);
    };
    if (!scope()) throw new RequestNotDispatched('Session selection changed.');
    if (this.isAttachmentPreparing(id)) {
      try { await this.lifecycles.waitForOpen(id); }
      catch (error) {
        if (!scope() || this.state.views[id]?.passiveHistory !== 'observing') throw error;
      }
    }
    if (!scope()) throw new RequestNotDispatched('Session selection changed.');
    const view = this.state.views[id];
    if (view.passiveHistory === 'observing' && view.nodeId && view.nodeConversationId) {
      const opening = this.attach(id, view.nodeId, scope);
      epoch = this.lifecycles.epoch(id) ?? epoch;
      await opening;
    }
    await this.waitForAttachment(id, scope);
  }
  routeCreated(session: { id: string; node: string; conversation: string }, current: () => boolean): Promise<AttachmentTarget> {
    return new Promise((resolve, reject) => {
      void this.lifecycles.command(session.id, {
        kind: 'open', node: session.node, conversation: session.conversation, current, routed: resolve,
      }).then(() => reject(new RequestNotDispatched('Created Session was retired before opening.')), reject);
    });
  }
  async attach(id: string, nodeId?: string, navigationCurrent: () => boolean = () => true, attached?: (target: AttachmentTarget) => void): Promise<void> {
    if (!navigationCurrent()) return;
    const view = this.state.views[id];
    if (view?.background && view.target && view.attachmentIntent === 'released' && !this.lifecycles.get(id)?.active) {
      await this.releaseDisplay(id);
      if (!navigationCurrent()) return;
    }
    const node = nodeId ?? (this.lifecycles.get(id) ? undefined : view?.nodeId);
    const conversation = node && node === view?.nodeId ? view.nodeConversationId : undefined;
    await this.lifecycles.command(id, { kind: 'open', node, conversation, current: navigationCurrent, attached });
  }
  private cancelObservationRetry(id: string) {
    this.observationRetries.get(id)?.cancel();
    this.observationRetries.delete(id);
  }
  private observationUnavailable(id: string) {
    const observation = this.lifecycles.observe(id);
    if (!observation) return;
    this.subscriptions.get(id)?.markUnavailable();

    const refresh = this.refreshes.get(id);
    if (refresh) refresh.dirty = false;
    const retry = this.observationRetries.get(id) ?? new RecoveryBackoff();
    this.observationRetries.set(id, retry);
    retry.schedule(() => {
      if (observation.current() && !this.refreshes.has(id)) void this.refresh(id).catch(() => {});
    });
    this.setSession(id, { observationState: 'unavailable' });
  }
  refresh(id: string): Promise<void> {
    const observation = this.lifecycles.observe(id);
    if (!observation) return Promise.resolve();
    this.observationRetries.get(id)?.cancel();
    const existing = this.refreshes.get(id);
    if (existing) {
      existing.dirty = true;
      return existing.work;
    }
    let begin!: (refresh: Promise<void>) => void;
    const work = new Promise<void>(resolve => { begin = resolve; });
    const refresh = { work, dirty: true };
    this.refreshes.set(id, refresh);
    begin(this.performRefresh(id, observation.proof, refresh));
    return work;
  }
  private async performRefresh(id: string, proof: Observation, refresh: SessionRefresh) {
    const target = proof.target, current = () => this.lifecycles.observes(id, proof);
    try {
      while (refresh.dirty && current()) {
        refresh.dirty = false;
        const applied = this.subscriptions.get(id)?.applied;
        this.subscriptions.get(id)?.retire();
        this.lifecycles.event(id, { type: 'OBSERVATION', proof, status: 'resynchronizing' });
        this.setSession(id, { observationState: 'checkpointLoading' });
        const { checkpoint } = await this.request({ method: 'session/checkpoint', params: { target, trace_records: traceInterests(this.state.views[id]?.trace) } }, 'checkpoint', undefined, current);
        if (!current()) return;
        validateRootCheckpoint(target, checkpoint, applied);
        this.setSession(id, { snapshot: checkpointSnapshot(checkpoint), checkpoint, preview: undefined, statisticsPreview: undefined, tracePreview: undefined,
          cursor:checkpoint.cursor,observationState:'subscribePending',
          ...(this.state.views[id]?.modelMutation?.generation!==this.state.generation?{modelMutation:undefined}:{}),history: refreshTranscript(this.state.views[id]?.history, checkpoint.snapshot.transcript),
          trace: this.traces.supersede(id, ({...refreshTrace(this.state.views[id]?.trace, checkpoint.snapshot.trace, checkpoint.snapshot.trace_updates,checkpoint.read_cut),fields:this.traces.rootFields(target)})), error: undefined });
        if (!await this.subscribeView(target, checkpoint.cursor, current)) return;
        if (!current() || refresh.dirty) continue;
        this.lifecycles.event(id, { type: 'OBSERVATION', proof, status: 'attached' });
        if (!current() || refresh.dirty) continue;
        this.reconcile(id);
        this.settleSubmissions(id);
        if (current() && !refresh.dirty) {
          void this.catalog.refreshDisplaySummary(id);
          void this.reading.refreshTranscriptDomain(id);
          if(traceInterestBatches(this.state.views[id]?.trace).length>1)void this.traces.refreshDomain(id).catch(error=>{if(current()&&this.state.views[id]?.trace)this.setSession(id,{trace:{...this.state.views[id].trace!,error:String(error)}});});
        }
      }
    } catch (error) {
      if (current()) {
        if (retryableObservation(error) && this.subscriptions.get(id)?.phase !== 'unavailable') {
          this.observationUnavailable(id);
        }
        this.lifecycles.event(id, { type: 'OBSERVATION', proof, status: 'stale', error: String(error) });
      }
      throw error;
    } finally {
      if (this.refreshes.get(id) === refresh) this.refreshes.delete(id);
    }
  }
  /** One authoritative snapshot reconciles every local operation it can settle. */
  private reconcile(id: string) {
    if (!this.lifecycles.observe(id)) return;
    this.controls.reconcileCompaction(id);
    this.models.reconcile(id);
    this.controls.reconcileCancellation(id);
    this.interactions.reconcile(id);
    this.repairInputReceipts(id);
    this.pruneUploadAttachments(id);
  }
  private readonly inputRepairs = new Set<string>();
  /** Application-owned settlement, retained only while its bounded uncertain
   * operation exists. A repaired receipt is the same evidence as a direct ACK. */
  private readonly inputAcknowledgements = new Map<string, {authorityId: string | undefined; conversationId: string; content: UserInputBlock[]; acknowledge?: SendOptions['acknowledged']; rejected?: SendOptions['rejected']}>();
  private repairInputReceipts(id:string) {
    const generation=this.state.generation;
    for(const operation of this.state.uncertain) {
      if(operation.sessionId!==id||!operation.conversationId||!operation.inputNodeId||!operation.inputId||this.inputRepairs.has(operation.id))continue;
      const target = {session_id:id, node_id:operation.inputNodeId, conversation_id: operation.conversationId};
      // Dismissing a diagnostic stops future lookups. The read already in
      // flight still belongs to the original draft until this generation ends.
      const inputId = operation.inputId;
      const owner = this.inputAcknowledgements.get(inputId);
      this.inputRepairs.add(operation.id);
      void this.request({method:'inbound/submissionLookup',params:{target,inputId}},'inbound_submission')
        .then(({acceptance,gate})=>{
          if (!this.current(generation)) return;
          if (!acceptance && gate?.status !== 'rejected' && gate?.status !== 'unconsumed') return;
          this.inputAcknowledgements.delete(inputId);
          if (owner && owner.authorityId === this.state.authorityId && owner.conversationId === target.conversation_id) {
            try {
              if (acceptance) owner.acknowledge?.({type:'inbound_accepted', ...acceptance});
              else owner.rejected?.(gate?.status === 'rejected' ? gate.reason : undefined);
            } catch (error) { console.error('App Server receipt observer failed', error); }
          }
          if (!this.current(generation)) return;
          const uncertain = this.state.uncertain.filter(value => value.id !== operation.id);
          const view = this.state.views[id];
          const selected = view?.target ? sameInputTarget(view.target, target)
            : view?.nodeId === target.node_id && view.nodeConversationId === target.conversation_id && view.attachmentIntent === 'wanted';
          if (!acceptance || !selected || !owner || owner.authorityId !== this.state.authorityId || owner.conversationId !== target.conversation_id) {
            this.publish({ uncertain });
            return;
          }
          const submissions = view.submissions ?? [];
          this.publish({ uncertain, views: { ...this.state.views, [id]: { ...view,
            submissions: submissions.some(value => value.messageId === acceptance.message_id)
              ? submissions : [...submissions, acceptedSubmission(acceptance.message_id, owner.content, operation.method)],
          } } });
          this.settleSubmissions(id);
        }).catch(()=>{}).finally(()=>this.inputRepairs.delete(operation.id));
    }
  }
  target(id: string) {
    return this.lifecycles.target(id);
  }
  /** Validate command/tree evidence against the acquired Node. Observation
   * never changes desired identity; switching belongs to its explicit lifecycle. */
  assertAttachmentNode(target: AttachmentTarget, nodeId: string) {
    const view = this.state.views[target.session_id];
    if (!sameTarget(view?.target, target) || view?.attachmentNodeId !== nodeId) throw new Error('Node does not own the current attachment.');
  }
  async send(id: string, text: string, receipts: readonly UploadReceipt[] = [], delivery: 'send' | 'steer' | 'queue' = 'send', options: SendOptions = {}) {
    if (receipts.some(receipt => receipt.session_id !== id)) throw new Error('Invalid Session upload receipts.');
    const content: UserInputBlock[] = [
      ...receipts.map(receipt => ({ type: 'upload' as const, ...receipt })),
      ...(text ? [{ type: 'text' as const, text }] : []),
    ];
    return this.sendContent(id, content, delivery, options);
  }
  async sendContent(id: string, content: UserInputBlock[], delivery: 'send' | 'steer' | 'queue' = 'send', { acknowledged, rejected, dispatchCurrent, destination }: SendOptions = {}) {
    const generation = this.state.generation;
    const attempt = this.state.views[id]?.snapshot?.attempt;
    const expectedTurnId = attempt && ['admitted', 'running'].includes(attempt.phase.type) ? attempt.attempt_id : undefined;
    const preparation = this.models.preparation(id);
    if (preparation) await preparation;
    if (!this.current(generation)) throw new Error('Connection changed before sending.');
    if (this.state.views[id]?.modelIntent) throw new Error(this.state.views[id].modelIntent?.error ?? 'Model selection is not ready.');
    if (this.state.views[id]?.modelMutation) throw new Error('Reread native model state before sending.');
    const attachment = destination ? undefined : this.target(id);
    if (attachment && !this.lifecycles.controls(id,this.state.views[id]?.attachmentObservation)) {
      throw new RequestNotDispatched('Attachment control authority was revoked.', 'stale_scope');
    }
    const target = inputTarget(destination ?? attachment!);
    if (target.session_id !== id) throw new RequestNotDispatched('Submission belongs to another Session.');
    const current = () => {
      const view = this.state.views[id];
      return this.current(generation) && !view?.deleting &&
        (!attachment || sameTarget(attachment,view?.target) && this.lifecycles.controls(id, view?.attachmentObservation)) &&
        (!view?.nodeId || view.nodeId === target.node_id) &&
        (!view?.nodeConversationId || view.nodeConversationId === target.conversation_id) &&
        (typeof dispatchCurrent === 'function' ? dispatchCurrent() : dispatchCurrent?.current() ?? true);
    };
    const admission = typeof dispatchCurrent === 'object' ? {...dispatchCurrent,current} : current;
    const inputId=randomUuid();
    this.inputAcknowledgements.set(inputId,{content,authorityId:this.state.authorityId,conversationId:target.conversation_id,acknowledge:acknowledged,rejected});
    const acknowledge: typeof acknowledged = result => { this.inputAcknowledgements.delete(inputId); acknowledged?.(result); };
    const settled = attachment && this.holdDelivery(attachment);
    try {
      if (delivery === 'steer') {
        if (!expectedTurnId) throw new RequestNotDispatched('The attempt is no longer active.', 'stale_scope');
        return await this.request({ method:'turn/steer', params:{target,content,expectedTurnId,inputId} }, 'turn_input_accepted', acknowledge, admission);
      }
      if (delivery !== 'queue') {
        return await this.request({ method:'turn/start', params:{target,content,inputId} }, 'turn_input_accepted', acknowledge, admission);
      }
      return await this.request({ method:'inbound/queue', params:{target,content,inputId} }, 'inbound_accepted', acknowledge, admission);
    } finally {
      settled?.();
      if (!this.state.uncertain.some(operation=>operation.inputId===inputId)) this.inputAcknowledgements.delete(inputId);
      else if (this.current(generation) && this.state.connection === 'connected') this.repairInputReceipts(id);
    }
  }
  private publishInbound(id: string, accepted?: Submission) {
    const view = this.state.views[id];
    if (!view) return;
    const inboundRequests = this.pipeline.inboundRequests(id);
    const submissions = view.submissions ?? [];
    this.setSession(id, { inboundRequests, sendingSubmissions: this.pipeline.sendingSubmissions(id), submissions: accepted && !submissions.some(item => item.messageId === accepted.messageId)
      ? [...submissions, accepted] : submissions });
    this.pruneUploadAttachments(id);
  }
  private pruneUploadAttachments(id: string) {
    const view = this.state.views[id];
    if (!view) return;
    const activeReceipts = new Set<string>();
    const activeFiles = new Set<string>();
    for (const submission of [...(view.sendingSubmissions ?? []), ...(view.submissions ?? [])]) {
      for (const block of submission.content ?? []) {
        if (block.type === 'upload') activeReceipts.add(uploadReceiptKey(block));
      }
    }
    for (const item of [...view.snapshot?.inbound.pending ?? [], ...view.snapshot?.inbound.followups ?? []]) {
      for (const block of item.message.content) {
        if (block.type === 'uploaded_file') activeFiles.add(uploadFileRefKey(block));
      }
    }
    this.uploads.pruneAttachments(id, activeReceipts, activeFiles);
  }
  observeFollowups(view: SessionView, rows: NonNullable<ViewSnapshot['inbound']['followups']>) {
    if (this.state.views[view.id]?.snapshot?.inbound !== view.snapshot?.inbound ||
        !this.isAttachmentObservationCurrent(view.id, view.attachmentObservation)) return;
    this.settleSubmissions(view.id, rows);
  }
  private settleSubmissions(id: string, page: NonNullable<ViewSnapshot['inbound']['followups']> = []) {
    if (!this.lifecycles.observe(id)) return;
    const view = this.state.views[id];
    if (!view?.snapshot || (!view.sendingSubmissions?.length && !view.submissions?.length)) return;
    const inbound = [...view.snapshot.inbound.pending ?? [], ...view.snapshot.inbound.followups ?? [], ...page];
    if (view.sendingSubmissions?.length) {
      const admitted = new Map<string, string>();
      for (const item of inbound) {
        if (item.input_id) admitted.set(item.input_id, item.message.id);
      }
      for (const entry of view.snapshot.transcript.entries ?? []) {
        if (entry.input_id && entry.item.type === 'message') admitted.set(entry.input_id, entry.item.message.id);
      }
      for (const descriptor of view.snapshot.message_descriptors ?? []) {
        if (descriptor.input_id && descriptor.identity) admitted.set(descriptor.input_id, descriptor.identity);
      }
      if (view.sendingSubmissions.some(item => item.sendingInputId && admitted.has(item.sendingInputId))) {
        this.pipeline.rememberAdmissions(id, admitted);
        this.setSession(id, { sendingSubmissions: this.pipeline.sendingSubmissions(id) });
      }
    }
    if (!view.submissions?.length) return;
    const observed = new Set([
      ...inbound.map(item => item.message.id),
      ...view.snapshot.messages.map(message => message.id),
      ...(view.snapshot.message_descriptors ?? []).map(row => row.identity),
      ...(view.snapshot.transcript.entries ?? []).flatMap(entry => entry.item.type === 'message' ? [entry.item.message.id] : []),
    ]);
    const remaining = view.submissions.filter(item => !observed.has(item.messageId));
    if (remaining.length !== view.submissions.length) {
      this.setSession(id, { submissions: remaining });
      this.pruneUploadAttachments(id);
    }
  }
  /** Intent events are synchronously admitted and projected by the Session actor. */
  async release(id: string): Promise<void> {
    this.recentHistory.delete(id);
    this.setSession(id, { closed: true, background: undefined, readingBookmark: undefined });
    this.auxiliary.clearDraft(id);
    this.models.release(id);
    await this.releaseDisplay(id);
  }
  private async releaseDisplay(id: string) {
    const generation = this.state.generation;
    await this.lifecycles.command(id, { kind: 'release', current: () => generation === this.state.generation });
    if (generation === this.state.generation) this.lifecycles.discardReleased(id);
  }
  private readonly deliveries = new Map<AttachmentTarget, { count: number; hidden: boolean }>();
  private holdDelivery(target: AttachmentTarget) {
    const delivery = this.deliveries.get(target) ?? { count: 0, hidden: false };
    this.deliveries.set(target, delivery);
    delivery.count++;
    return () => {
      if (--delivery.count) return;
      this.deliveries.delete(target);
      const id = target.session_id;
      if (delivery.hidden && this.state.views[id]?.target === target) void this.releaseDisplay(id).catch(() => {});
    };
  }
  async focusSession(visible?: string, preparing?: string) {
    for (const [target, delivery] of this.deliveries) delivery.hidden = target.session_id !== visible && target.session_id !== preparing;
    const hidden = Array.from(this.lifecycles.background(visible, preparing));
    await Promise.allSettled(hidden.map(id => {
      const target = this.state.views[id]?.target;
      if (!target || !this.deliveries.has(target)) return this.releaseDisplay(id);
    }));
  }
  private async forkReceipt(session_id: string, correlation: string) {
    const result = await this.request({ method: 'session/forkReceipt', params: { session_id, correlation } },
      ['session_transition', 'fork_receipt_missing']).catch(() => undefined);
    if (result?.type !== 'session_transition') return;
    this.publish({ uncertain: this.state.uncertain.filter(item => item.forkCorrelation !== correlation) });
    return result;
  }

  async forkSession(params: Omit<Extract<Request1, { method: 'thread/fork' }>['params'], 'correlation' | 'numbered_title'>, admission: OperationAdmission | (() => boolean)) {
    const correlation = randomUuid();
    const generation = this.state.generation;
    try {
      return await this.request({ method: 'thread/fork', params: { ...params, correlation, numbered_title: true } }, 'session_transition', undefined, admission);
    } catch (error) {
      if (!isOutcomeUncertain(error) || !this.current(generation)) throw error;
      const receipt = await this.forkReceipt(params.session_id, correlation);
      if (!receipt) throw error;
      return receipt;
    }
  }

  private branchReceipt(session_id: string, correlation: string) {
    return this.request({ method: 'session/branchReceipt', params: { session_id, correlation } }, ['branch_accepted', 'branch_receipt_missing']);
  }
  async submitBranch(params: Omit<Extract<Request1, { method: 'session/submitBranch' }>['params'], 'correlation'>, current: () => boolean) {
    const { session_id: id, node_id: node } = params.target;
    let accepted: Extract<MethodResult, { type: 'branch_accepted' }> | undefined;
    await this.lifecycles.command(id, { kind: 'switch', node, current, branch: {
      params: { ...params, correlation: randomUuid() },
      accepted: result => { accepted = result; },
    } }, true);
    if (!accepted) throw new Error('Branch submission retired.');
    return accepted;
  }
  switchNode(id: string, nodeId: string, current: () => boolean = () => true): Promise<void> {
    const target = this.state.views[id]?.target;
    return this.lifecycles.command(id, { kind: 'switch', node: nodeId, current }, true).then(() => {}, async error => {
      if (error instanceof RpcFailure && error.error.data?.kind === 'invalid_state' && target === this.state.views[id]?.target) {
        await this.refresh(id);
      }
      throw error;
    });
  }
  private retireObservationWork(id: string) {
    this.cancelObservationRetry(id);
    this.subscriptions.get(id)?.retire();
    this.subscriptions.delete(id);
    this.reading.retire(id);
    this.traces.retire(id);
    this.refreshes.delete(id);
  }
  private retireAttachmentWork(id: string) {
    this.retireObservationWork(id);
    this.uploads.retire(id);
    this.catalog.forgetAttachment(id);
    this.setSession(id,{history:this.initialized?undefined:this.state.views[id]?.history,submissions:undefined,sendingSubmissions:undefined,turnOutline:undefined,turnNavigation:undefined});
  }
  /** Resample admission proofs after their browser owner retires. No native
   * transaction is cancelled after dispatch. */
  recheckAdmissions() { queueMicrotask(() => this.pipeline.pump()); }
  clearError() { this.publish({ error: undefined }); }
  acknowledgeDiagnostic(id: string) {
    const inputId=this.state.uncertain.find(item=>item.id===id)?.inputId;
    if(inputId)this.inputAcknowledgements.delete(inputId);
    this.publish({ uncertain: this.state.uncertain.filter(item => item.id !== id) });
  }
}
