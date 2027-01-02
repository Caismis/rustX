import { sameInputTarget, sameTarget } from '../../../protocol/app-server/attachment-identity';
import { ATTACHMENT_REQUEST_CAPACITY, hasResponseDeadline, requestEffect, requestLane } from '../../../protocol/app-server/method-policy';
import { ConnectionClosedError, OutcomeUncertain, RequestAdmissionDeferred, RequestNotDispatched, type RequestNotDispatchedReason, RpcFailure, TraceScopeReplacedError } from './errors';
import { type ClientView, type OperationAdmission, type SessionView, type Socket, type Submission, type UncertainOperation } from './contracts';
import type { MethodResult, Request, Request1, Response } from '../../../protocol/app-server/v109';

export function acceptedSubmission(messageId: string, content: Submission['content'], method: Request1['method'], disposition?: 'started' | 'steered'): Submission {
  const steering = disposition ? disposition === 'steered' : method === 'turn/steer';
  return { messageId, content, placement: method === 'inbound/queue' ? 'queued' : steering ? 'steering' : 'transcript' };
}

interface Pending {
  /** Pure actor authority, evaluated after caller-owned admission callbacks. */
  authority?: () => boolean;
  dispatchCurrent?: (() => boolean) | OperationAdmission;
  /** Final validation holding an RPC slot; `timer` is its deadline until send. */
  validation?: AbortController;
  acknowledged?: (result: MethodResult) => void;
  request: Request;
  sessionId?: string;
  mutation: boolean;
  /** Only unsent requests own their measured frame. */
  raw: string | undefined;
  readonly sent: boolean;
  observedMessageId?: string;
  expected: readonly MethodResult['type'][];
  resolve: (result: MethodResult) => void;
  reject: (error: Error) => void;
  timer?: ReturnType<typeof setTimeout>;
}
const mayCommit = (operation: Request1) => requestEffect(operation) === 'side_effecting';
const DOMAIN_CAPACITY = { control: 2, observation: 8, metadata: 2, attachment: ATTACHMENT_REQUEST_CAPACITY } as const;
const REQUEST_CAPACITY = 64;
const READER_CAPACITY = REQUEST_CAPACITY / 4;
const RPC_CAPACITY = 6;
const VALIDATION_CAPACITY = 2;

const dispatchCurrent = ({ dispatchCurrent: proof }: Pending) => !proof || (typeof proof === 'function' ? proof() : proof.current());

/** What the request pipeline reads from its connection. */
export interface RequestPipelinePort {
  timeoutMs(): number;
  socket(): Socket | undefined;
  initialized(): boolean;
  state(): Readonly<ClientView>;
  current(generation: number): boolean;
  /** Ends the connection of `generation` as stale, if it is still current. */
  lose(generation: number, transient?: boolean): void;
  /** Session lifecycle operations carry a one-use actor admission proof. */
  claimLifecycleAdmission(admission: OperationAdmission): boolean;
  observes(id: string, admission: SessionView['attachmentObservation']): boolean;
  controls(id: string, admission: SessionView['attachmentObservation']): boolean;
  /** The turn requests this pipeline owns for Session `id` changed. */
  inboundChanged(id: string): void;
  /** A turn request of Session `id` was answered; `accepted` names the acknowledged message. */
  inboundAnswered(id: string, accepted?: Submission): void;
  /** A native lineage commit whose durability is uncertain. */
  uncertainCommit(operation: UncertainOperation): void;
  /** Capacity became available again at this readiness cut. */
  admissionAvailable(revision: number): void;
}

/** The bounded request pipeline of one WebSocket connection: id allocation,
 * lane capacity derived from the shared method policy, operation admission
 * re-validated adjacent to send, response correlation and deadlines. No call
 * is ever retried; a sent mutation whose response is lost becomes uncertain
 * exactly once, when the connection ends. */
export class RequestPipeline {
  private nextId = 0;
  private pending = new Map<string, Pending>();
  private admissionRevision = 0;
  private admissionNotification = false;
  constructor(private readonly port: RequestPipelinePort) {}

  get size() { return this.pending.size; }
  /** Sessions with requests still owned by this pipeline, sent or not. */
  sessions(): string[] { return [...this.pending.values()].flatMap(item => item.sessionId ? [item.sessionId] : []); }
  /** Current-generation turn/start and turn/steer requests of one Session. */
  inboundRequests(id: string): number {
    return [...this.pending.values()].filter(item =>
      (item.request.method === 'turn/start' || item.request.method === 'turn/steer' || item.request.method === 'inbound/queue') && item.sessionId === id).length;
  }
  rememberAdmissions(id: string, admitted: ReadonlyMap<string, string>) {
    const target = this.port.state().views[id]?.target;
    for (const pending of this.pending.values()) {
      const { request } = pending;
      if (pending.sent && (request.method === 'inbound/queue' || request.method === 'turn/steer') && sameInputTarget(target, request.params.target)) {
        pending.observedMessageId ??= admitted.get(request.params.inputId);
      }
    }
  }
  sendingSubmissions(id: string): Submission[] {
    const target = this.port.state().views[id]?.target;
    return [...this.pending.values()].flatMap(pending => {
      const { request, sent } = pending;
      if (!sent || (request.method !== 'inbound/queue' && request.method !== 'turn/steer') || !sameInputTarget(target, request.params.target)) return [];
      const { inputId, content } = request.params;
      if (pending.observedMessageId) return [];
      return [{ messageId: `sending:${inputId}`, sendingInputId: inputId, content, placement: request.method === 'turn/steer' ? 'steering' : 'queued' }];
    });
  }
  private capacityReleased() {
    ++this.admissionRevision;
    if (this.admissionNotification) return;
    this.admissionNotification = true;
    queueMicrotask(() => {
      this.admissionNotification = false;
      if (this.port.socket() && this.port.initialized() && this.pending.size < REQUEST_CAPACITY) this.port.admissionAvailable(this.admissionRevision);
    });
  }
  /** Correlation only. No call is ever retried. Every payload is a generated union. */
  async request<T extends MethodResult['type']>(operation: Request1, expected: T | readonly T[], acknowledged?: (result: Extract<MethodResult, { type: T }>) => void, dispatchCurrent?: (() => boolean) | OperationAdmission, observationSignal?: AbortSignal): Promise<Extract<MethodResult, { type: T }>> {
    const allowed: readonly MethodResult['type'][] = typeof expected === 'string' ? [expected] : expected;
    if (!this.port.socket() || (!this.port.initialized() && operation.method !== 'initialize')) throw new RequestNotDispatched('Connect and initialize first.', 'offline');
    if (['thread/resume', 'session/detach', 'session/submitBranch', 'session/switchNode', 'session/delete', 'session/recoverDeletion'].includes(operation.method)
      && (typeof dispatchCurrent !== 'object' || !this.port.claimLifecycleAdmission(dispatchCurrent))) throw new RequestNotDispatched('Session lifecycle operations require actor admission.', 'stale_scope');
    let authority: (() => boolean) | undefined;
    if ('target' in operation.params && 'attachment_id' in operation.params.target
      && mayCommit(operation)
      && operation.method !== 'session/detach' && operation.method !== 'session/switchNode') {
      const target = operation.params.target, id = target.session_id;
      const admission = this.port.state().views[id]?.attachmentObservation;
      const current = () => (operation.method === 'turn/interrupt' || operation.method === 'context/compact' || operation.method === 'auxiliary/cancel'
        ? this.port.observes(id, admission)
        : this.port.controls(id, admission)) && sameTarget(admission?.target, target);
      if (!current()) throw new RequestNotDispatched('Attachment control authority was revoked.', 'stale_scope');
      authority = current;
    }
    if ((operation.method.startsWith('artifact/') || operation.method === 'agent/artifactRead') && [...this.pending.values()].filter(item => (item.request.method.startsWith('artifact/') || item.request.method === 'agent/artifactRead')).length >= 2) throw new RequestNotDispatched('Artifact transfer capacity reached. Retry after current transfers finish.', 'capacity');
    const lane = requestLane(operation.method);
    if (lane === 'control' && operation.method !== 'session/detach' && !this.controlAvailable(operation.method)) {
      throw new RequestNotDispatched('Client control capacity reached. Inspect current operations before issuing another.', 'capacity');
    }
    if (lane === 'attachment' && [...this.pending.values()].filter(item => requestLane(item.request.method) === lane).length >= DOMAIN_CAPACITY[lane]) {
      throw new RequestNotDispatched(`Client ${lane} capacity reached. Inspect current operations before issuing another.`, 'capacity');
    }
    if (requestEffect(operation) === 'read' && lane !== 'control') {
      if (this.pending.size >= REQUEST_CAPACITY - DOMAIN_CAPACITY.control
        || [...this.pending.values()].filter(item => item.request.method === operation.method && requestEffect(item.request) === 'read').length >= READER_CAPACITY) {
        throw new RequestAdmissionDeferred(this.admissionRevision);
      }
    }
    if (this.pending.size >= REQUEST_CAPACITY) throw new RequestAdmissionDeferred(this.admissionRevision);
    if (mayCommit(operation) && this.port.state().uncertain.length + this.pending.size >= REQUEST_CAPACITY) throw new RequestNotDispatched('Uncertain-operation capacity reached. Inspect and acknowledge diagnostics first.', 'capacity');
    const generation = this.port.state().generation;
    const id = `${generation}:${++this.nextId}`;
    const request: Request = { jsonrpc: '2.0', id, ...operation };
    let raw: string;
    try {
      // Correlation and optimistic input must keep the identity and content
      // measured here, even while caller-owned admission is awaiting I/O.
      request.params = { ...request.params };
      if ('target' in request.params) request.params.target = { ...request.params.target };
      if (request.method === 'turn/start' || request.method === 'turn/steer' || request.method === 'inbound/queue') {
        request.params.content = request.params.content.map(block => ({ ...block }));
      }
      raw = JSON.stringify(request);
      if (new TextEncoder().encode(raw).length > 1_048_576) throw new Error('Request exceeds the App Server 1 MiB limit.');
    } catch (cause) { throw new RequestNotDispatched(cause); }
    let abortObservation = () => {};
    const work = new Promise<MethodResult>((resolve, reject) => {
      const params = operation.params;
      const sessionId = operation.method==='thread/resume' ? Object.values(this.port.state().views).find(view=>view.nodeConversationId===operation.params.threadId||view.target?.conversation_id===operation.params.threadId)?.id : 'target' in params && 'session_id' in params.target ? params.target.session_id : 'session_id' in params ? params.session_id ?? undefined : undefined;
      this.pending.set(id, { request, sessionId, mutation: mayCommit(operation), raw, get sent() { return this.raw === undefined; }, expected: allowed, resolve, reject, dispatchCurrent, authority, acknowledged: result => acknowledged?.(result as Extract<MethodResult, { type: T }>) });
      abortObservation = () => {
        const auxiliaryRead = ['auxiliary/status', 'auxiliary/result', 'auxiliary/submissionLookup'].includes(operation.method);
        if (operation.method !== 'agent/observe' && !auxiliaryRead) return;
        const pending = this.pending.get(id);
        if (!pending) return;
        if (!pending.sent) { this.refuse(pending, new Error('Observation retired before dispatch')); this.pump(); }
        else if (auxiliaryRead) void this.request({method:'delivery/cancel',params:{request_id:id}},'delivery_cancel').catch(() => {});
        else void this.request({method:'agent/observeCancel',params:{request_id:id}},'agent_observe_cancelled').catch(() => {});
      };
      observationSignal?.addEventListener('abort', abortObservation, {once:true});
      if (observationSignal?.aborted) abortObservation();

      if (operation.method === 'turn/start' || operation.method === 'turn/steer' || operation.method === 'inbound/queue') this.port.inboundChanged(operation.params.target.session_id);
      this.pump();
    });
    const result = observationSignal ? await work.finally(() => observationSignal.removeEventListener('abort', abortObservation)) : await work;
    if (!this.port.current(generation)) throw new TraceScopeReplacedError('Obsolete connection response; inspect the current authoritative state.');
    if (!allowed.includes(result.type)) {
      this.port.lose(this.port.state().generation);
      throw new Error(`Incompatible response: expected ${allowed.join(' or ')}, received ${result.type}.`);
    }
    return result as Extract<MethodResult, { type: T }>;
  }
  private dispatchAllowed(pending: Pending): boolean {
    try {
      return dispatchCurrent(pending) && (!pending.authority || pending.authority())
        && !!this.port.socket() && this.pending.get(String(pending.request.id)) === pending && !pending.sent;
    }
    catch (cause) { this.refuse(pending, cause); return false; }
  }
  /** A cancelled read remains the native admission owner until its correlated
   * terminal response arrives. Replacements wait in the existing bounded queue;
   * cancellation and reads of other exact targets retain their own lanes. */
  private observeOccupied(pending: Pending): boolean {
    const request = pending.request;
    if (request.method !== 'agent/observe') return false;
    return [...this.pending.values()].some(other => other !== pending && other.sent
      && other.request.method === 'agent/observe'
      && other.request.params.agent_id === request.params.agent_id
      && sameTarget(other.request.params.target, request.params.target));
  }
  private controlAvailable(method: Request1['method']): boolean {
    let used = 0;
    for (const item of this.pending.values()) {
      if (requestLane(item.request.method) !== 'control') continue;
      if (item.request.method === 'session/detach') {
        if (!item.sent && !item.validation) continue;
        if (method === 'session/detach') return false;
      }
      if (++used >= DOMAIN_CAPACITY.control) return false;
    }
    return true;
  }
  pump() {
    // An obsolete proof releases its reservation now, never after its Host read.
    for (const pending of this.pending.values()) if (pending.validation && !this.dispatchAllowed(pending)) this.refuse(pending);
    let occupied = [...this.pending.values()].filter(p => (p.sent || p.validation) && requestLane(p.request.method) === 'rpc').length;
    let observing = [...this.pending.values()].filter(p => p.sent && requestLane(p.request.method) === 'observation').length;
    let metadata = [...this.pending.values()].filter(p => (p.sent || p.validation) && requestLane(p.request.method) === 'metadata').length;
    let attaching = [...this.pending.values()].filter(p => (p.sent || p.validation) && requestLane(p.request.method) === 'attachment').length;
    let validating = [...this.pending.values()].filter(p => p.validation).length;
    for (const pending of this.pending.values()) {
      if (!this.port.socket()) break;
      const lane = requestLane(pending.request.method);
      if (pending.sent || pending.validation || (lane === 'rpc' && occupied >= RPC_CAPACITY) || (lane === 'observation' && observing >= DOMAIN_CAPACITY.observation) || (lane === 'metadata' && metadata >= DOMAIN_CAPACITY.metadata) || (lane === 'attachment' && attaching >= DOMAIN_CAPACITY.attachment)) continue;
      if (!this.dispatchAllowed(pending)) { this.refuse(pending); continue; }
      if (this.observeOccupied(pending)) continue;
      if (pending.request.method === 'session/detach' && !this.controlAvailable(pending.request.method)) continue;
      const proof = typeof pending.dispatchCurrent === 'object' ? pending.dispatchCurrent : undefined;
      if (proof && validating >= VALIDATION_CAPACITY) continue;
      if (lane === 'rpc') occupied++;
      if (lane === 'observation') observing++;
      if (lane === 'metadata') metadata++;
      if (lane === 'attachment') attaching++;
      if (proof) {
        validating++;
        const validation = new AbortController();
        pending.validation = validation;
        pending.timer = setTimeout(() => {
          this.refuse(pending, new Error('Operation admission validation timed out. No operation was sent.')); this.pump();
        }, this.port.timeoutMs());
        let checked: Promise<boolean>;
        try { checked = proof.validate(validation.signal); }
        catch (cause) {
          this.refuse(pending, cause);
          if (lane === 'rpc') occupied--;
          if (lane === 'metadata') metadata--;
          if (lane === 'attachment') attaching--;
          if (lane === 'observation') observing--;
          validating--; continue;
        }
        void checked.then(allowed => {
          if (pending.validation !== validation) return;
          if (!allowed || !this.dispatchAllowed(pending)) this.refuse(pending);
          else { pending.validation = undefined; clearTimeout(pending.timer); this.sendPending(pending); }
        }, cause => {
          if (pending.validation === validation) this.refuse(pending, cause);
        }).finally(() => this.pump());
      } else this.sendPending(pending);
    }
  }
  private refuse(pending: Pending, cause: unknown = new Error('Authority changed before dispatch. No operation was sent.'), reason: RequestNotDispatchedReason = 'stale_scope') {
    if (pending.sent || !this.pending.delete(String(pending.request.id))) return;
    this.capacityReleased();
    clearTimeout(pending.timer); pending.validation?.abort(); pending.validation = undefined;
    pending.reject(new RequestNotDispatched(cause, reason));
    if (pending.request.method === 'turn/start' || pending.request.method === 'turn/steer' || pending.request.method === 'inbound/queue') this.port.inboundChanged(pending.request.params.target.session_id);
  }
  private sendPending(pending: Pending) {
    const socket = this.port.socket(), generation = this.port.state().generation;
    if (!this.dispatchAllowed(pending)) { this.refuse(pending); return; }
    if (!socket || this.port.socket() !== socket || !this.port.current(generation)
      || this.pending.get(String(pending.request.id)) !== pending || pending.sent) return;
    if (this.observeOccupied(pending)) return;
    if (socket.readyState !== 1) { this.port.lose(generation, true); return; }
    const raw = pending.raw;
    if (raw === undefined) return;
    pending.raw = undefined;
    if (pending.request.method.startsWith('fs/') && requestEffect(pending.request) === 'read') {
      // Client reads share a connection with Office conversion. Allow the
      // native 60s deadline plus transit, then retire only the waiting read.
      const office = pending.request.method === 'fs/readToolFile' && pending.request.params.officePdf;
      pending.timer = setTimeout(() => {
        if (!this.pending.delete(String(pending.request.id))) return;
        this.capacityReleased();
        pending.reject(new Error(office ? 'converter_timeout' : 'capacity'));
        this.pump();
      }, 65_000);
    } else if (hasResponseDeadline(pending.request.method) && (pending.request.method === 'agent/observeCancel'
      || ['rpc', 'metadata', 'observation'].includes(requestLane(pending.request.method)))) {
      pending.timer = setTimeout(() => this.port.lose(generation, true), this.port.timeoutMs());
    }
    try { socket.send(raw); } catch { this.port.lose(generation, true); }
    if ((pending.request.method === 'inbound/queue' || pending.request.method === 'turn/steer') && this.pending.has(String(pending.request.id))) this.port.inboundChanged(pending.request.params.target.session_id);
    try { if (typeof pending.dispatchCurrent === 'object') pending.dispatchCurrent.sent?.(); }
    catch (error) { console.error('App Server dispatch observer failed', error); }
  }
  /** Correlates one decoded response of `generation`. A response naming no
   * transmitted request is ignored; a malformed one loses the connection. */
  response(value: Response, generation: number): void {
    const pending = value.id !== null ? this.pending.get(String(value.id)) : undefined;
    if (!pending || !pending.sent) return;
    if (('result' in value) === ('error' in value) ||
        ('result' in value && (!value.result || !pending.expected.includes(value.result.type)))) {
      this.port.lose(generation); return;
    }
    this.pending.delete(String(value.id)); clearTimeout(pending.timer);
    this.capacityReleased();
    if ('error' in value && (pending.request.method === 'session/submitBranch' || pending.request.method === 'thread/fork' || pending.request.method === 'session/forkProjection')
      && (value.error.data?.kind === 'outcome_unknown' || value.error.data?.kind === 'committed_durability_uncertain')) {
      this.port.uncertainCommit({ id: String(value.id), method: pending.request.method, sessionId: pending.sessionId,
        generation, ...lineageCorrelation(pending.request) });
    }
    if ('error' in value && value.error.data?.kind === 'outcome_unknown'
      && (pending.request.method === 'inbound/queue' || pending.request.method === 'turn/start' || pending.request.method === 'turn/steer')) {
      const {inputId,target}=pending.request.params;
      this.port.uncertainCommit({id:String(value.id),method:pending.request.method,sessionId:target.session_id,generation,inputId,inputNodeId:target.node_id,conversationId:target.conversation_id});
    }
    if ('result' in value && value.result?.type === 'session_transition' && value.result.durability_diagnostic) {
      this.port.uncertainCommit({ id: String(value.id), method: pending.request.method, sessionId: value.result.session.id, generation,
        committedNode: { sessionId: value.result.session.id, nodeId: value.result.session.active_node }, diagnostic: value.result.durability_diagnostic });
    }
    try {
      if ('result' in value) pending.acknowledged?.(value.result);
    } catch (error) {
      console.error('App Server acknowledgement observer failed', error);
    }
    try {
      const operation = pending.request;
      if (operation.method === 'turn/start' || operation.method === 'turn/steer' || operation.method === 'inbound/queue') {
        const target = operation.params.target;
        const view = this.port.state().views[target.session_id];
        const selected = view?.target ? sameInputTarget(view.target, target)
          : view && (!view.nodeId || view.nodeId === target.node_id) && (!view.nodeConversationId || view.nodeConversationId === target.conversation_id);
        const accepted: Submission | undefined = 'result' in value && (value.result.type === 'inbound_accepted' || value.result.type === 'turn_input_accepted') && selected
          ? acceptedSubmission(value.result.message_id, operation.params.content, operation.method, value.result.type === 'turn_input_accepted' ? value.result.disposition : undefined) : undefined;
        this.port.inboundAnswered(target.session_id, accepted?.messageId === pending.observedMessageId ? undefined : accepted);
      }
    } catch (error) {
      console.error('App Server response presentation failed', error);
    } finally {
      if ('error' in value) pending.reject(new RpcFailure(value.error));
      else if ('result' in value) pending.resolve(value.result);
      this.pump();
    }
  }
  /** The connection ended: every request settles now. A sent mutation becomes
   * uncertain exactly once; unsent work was provably never dispatched. */
  disconnect(generation: number): UncertainOperation[] {
    const uncertain: UncertainOperation[] = [];
    for (const [id, pending] of this.pending) {
      clearTimeout(pending.timer); pending.validation?.abort(); pending.validation = undefined;
      if (pending.sent && pending.mutation) {
        const params = pending.request.params;
        uncertain.push({ id, method: pending.request.method, sessionId: pending.sessionId, generation,
          ...lineageCorrelation(pending.request),
          ...(pending.request.method === 'session/uploadPrepare' ? { uploadOperationId: pending.request.params.operation_id } : {}),
          ...(pending.request.method === 'context/compact' ? { compactionRequestId: pending.request.params.request_id } : {}),
          ...('inputId' in params && 'target' in params ? {inputId:params.inputId,inputNodeId:params.target.node_id,conversationId:params.target.conversation_id} : {}),
        });
        pending.reject(new OutcomeUncertain());
      } else pending.reject(pending.sent
        ? new ConnectionClosedError('Disconnected before a response.')
        : new RequestNotDispatched('Disconnected before a response. Unsent operations were discarded.', 'offline'));
    }
    this.pending.clear();
    return uncertain;
  }
}

function lineageCorrelation(request: Request1) {
  if (request.method === 'session/submitBranch') return { branchCorrelation: request.params.correlation };
  if (request.method === 'thread/fork' || request.method === 'session/forkProjection') return { forkCorrelation: request.params.correlation };
  return {};
}
