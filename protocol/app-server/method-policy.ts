/**
 * The one exhaustive App Server method policy shared by every client
 * (Issue #487).
 *
 * Each generated method states, deliberately, what a lost response may mean
 * and which bounded client lane it occupies:
 *
 * - `read`: pure observation; a lost response is safely retryable.
 * - `connection_local`: state that dies with this connection (negotiation,
 *   subscriptions, cancellation of this connection's own requests); never an
 *   authoritative product/runtime change.
 * - `side_effecting`: may have committed when its response is lost, so the
 *   outcome is uncertain and nothing is replayed.
 *
 * Lanes keep observation and admission from occupying the slots needed to
 * stop or inspect work (`control`). Inert Session catalog reads and identity
 * creation have a finite lane so cold attachments cannot block first submission.
 * `unbounded` marks domain settlement
 * that has no RPC response deadline. Each transport keeps its own queue,
 * backpressure and lifetime implementation; only these semantics are shared.
 *
 * Pure and browser-safe: generated types only.
 */
import type { Request1 } from './v91.ts';

export type MethodName = Request1['method'];
export type MethodEffect = 'read' | 'side_effecting' | 'connection_local';
export type RequestLane = 'observation' | 'control' | 'metadata' | 'attachment' | 'rpc';
/** Native connection::MAX_ATTACHMENTS; lifecycle waiters have their own finite lane. */
export const ATTACHMENT_REQUEST_CAPACITY = 32;

interface MethodPolicy {
  readonly effect: MethodEffect;
  /** Absent: the ordinary `rpc` lane. */
  readonly lane?: Exclude<RequestLane, 'rpc'>;
  /** Domain settlement with no RPC response deadline. */
  readonly unbounded?: true;
  /** Parameter-sensitive reads of an otherwise effectful method. */
  readonly readWhen?: (request: Request1) => boolean;
}

export const METHOD_POLICY: Readonly<Record<MethodName, MethodPolicy>> = Object.freeze({
  'command/exec': { effect: 'side_effecting', unbounded: true },
  'command/exec/write': { effect: 'side_effecting' },
  'command/exec/resize': { effect: 'connection_local' },
  'command/exec/terminate': { effect: 'connection_local', lane: 'control' },
  'fs/readFile': { effect: 'read' },
  'fs/getMetadata': { effect: 'read' },
  'fs/readDirectory': { effect: 'read' },
  'fs/writeFile': { effect: 'side_effecting' },
  'fs/createDirectory': { effect: 'side_effecting' },
  'fs/remove': { effect: 'side_effecting' },
  'fs/move': { effect: 'side_effecting' },
  'fs/copy': { effect: 'side_effecting' },
  'fs/watch': { effect: 'connection_local' },
  'fs/unwatch': { effect: 'connection_local', lane: 'control' },
  'plugin/list': { effect: 'read' },
  'plugin/refresh': { effect: 'side_effecting', unbounded: true },
  'skills/list': { effect: 'read' },
  'skills/read': { effect: 'read' },
  'mcp/catalog': { effect: 'read', unbounded: true },
  // Native admission gives only agent/observe the separate observation lane.
  // These historical reads share ordinary capacity with transcript/projections.
  'conversation/changes': { effect: 'read' },
  'conversation/changeDiff': { effect: 'read' },
  'auxiliary/classify': { effect: 'side_effecting' },
  'auxiliary/btw': { effect: 'side_effecting' },
  'auxiliary/status': { effect: 'read' },
  'auxiliary/result': { effect: 'read' },
  'auxiliary/submissionLookup': { effect: 'read' },
  'auxiliary/cancel': { effect: 'side_effecting', lane: 'control' },
  'auxiliary/discard': { effect: 'side_effecting' },
  'session/switchNode': { effect: 'side_effecting' },
  'session/transcript': { effect: 'read' },
  'session/history': { effect: 'read' },
  'session/historyContentRead': { effect: 'read' },
  'session/historyPage': { effect: 'read' },
  'session/historyValueRead': { effect: 'read' },
  'session/statistics': { effect: 'read' },
  'session/traceHistory': { effect: 'read' },
  'session/traceSearch': { effect: 'read' },
  'session/traceHistoryDetail': { effect: 'read' },
  'session/tracePage': { effect: 'read' },
  'session/traceValueRead': { effect: 'read' },
  'session/traceContentRead': { effect: 'read' },
  'session/turns': { effect: 'read' },
  'agent/transcript': { effect: 'read' },
  'agent/turns': { effect: 'read' },
  'agent/trace': { effect: 'read' },
  'agent/traceLocateTool': { effect: 'read' },
  'agent/traceDetail': { effect: 'read' },
  'agent/statistics': { effect: 'read' },
  'session/trace': { effect: 'read' },
  'session/traceLocateTool': { effect: 'read' },
  'session/traceLocateWorkflow': { effect: 'read' },
  'agent/traceLocateWorkflow': { effect: 'read' },
  // Inspection detail is a pure historical read: it advances no cursor,
  // consumes no pending work, and settles nothing, so a lost response is
  // safely retryable.
  'session/traceDetail': { effect: 'read' },
  'session/traceLive': { effect: 'read' },
  'session/projections': { effect: 'read' },
  'session/forkProjection': { effect: 'side_effecting' },
  'artifact/read': { effect: 'read' },
  // Bounded pure reads under transport-granted delivery access.
  'delivery/read': { effect: 'read' },
  'delivery/range': { effect: 'read' },
  'delivery/locate': { effect: 'read' },
  // Names an in-flight request of this connection only.
  'delivery/cancel': { effect: 'connection_local', lane: 'control' },
  'session/uploadPrepare': { effect: 'side_effecting' },
  'session/uploadStatus': { effect: 'read' },
  'configuration/sourcesRead': { effect: 'read' },
  'model/probe': { effect: 'side_effecting' },
  'hooks/list': { effect: 'read' },
  'mcp/sourceRead': { effect: 'read', unbounded: true },
  'mcp/probe': { effect: 'read', unbounded: true },
  'session/effectiveConfiguration': { effect: 'read' },
  'session/effectiveConfigurationValueRead': { effect: 'read' },
  'session/effectiveConfigurationPage': { effect: 'read' },
  // Native owns the atomic source write (including targeted plugin selection
  // edits on a bound Client) and the following consumer-state capture. A large
  // source or retained consumer set can outlive an RPC clock. Expiring that
  // clock cannot cancel publication and discards its receipt.
  'configuration/sourceWrite': { effect: 'side_effecting', unbounded: true },
  // Exact scoped Workflow file reads and offline candidate checks: they
  // execute, prepare and write nothing (Issue #491).
  'workflow/list': { effect: 'read' },
  'workflow/read': { effect: 'connection_local' },
  'workflow/documentBegin': { effect: 'connection_local' },
  'workflow/documentWrite': { effect: 'connection_local' },
  'workflow/documentFinish': { effect: 'connection_local' },
  'workflow/documentRead': { effect: 'read' },
  'workflow/documentRelease': { effect: 'connection_local' },
  'workflow/modelChoices': { effect: 'read' },
  'tools/catalog': { effect: 'read', unbounded: true },
  'workflow/check': { effect: 'connection_local' },
  'workflow/checkReportRead': { effect: 'read' },
  'workflow/checkReportRelease': { effect: 'connection_local' },
  'workflow/analyze': { effect: 'read' },
  'session/model': { effect: 'read' },
  'session/models': { effect: 'read' },
  'session/setModel': { effect: 'side_effecting' },
  'session/selectModel': { effect: 'side_effecting' },
  'resources/read': { effect: 'read' },
  'context/compact': { effect: 'side_effecting', unbounded: true },
  'workflow/scheduled/getRecovery': { effect: 'read' },
  'workflow/scheduled/cancel': { effect: 'side_effecting' },
  'workflow/scheduled/reconcile': { effect: 'side_effecting' },
  'schedule/list': { effect: 'read' },
  'schedule/catalog': { effect: 'read' },
  'schedule/promptPage': { effect: 'read' },
  'schedule/get': { effect: 'read' },
  'schedule/command': { effect: 'side_effecting' },
  'goal/control': { effect: 'side_effecting', readWhen: request => request.method === 'goal/control' && request.params.control.action === 'show' },
  'job/output': { effect: 'read', unbounded: true },
  'job/supervised': { effect: 'read' },
  'job/kill': { effect: 'side_effecting', unbounded: true },
  'job/status': { effect: 'read' },
  'job/list': { effect: 'read' },
  'job/wait': { effect: 'read', unbounded: true },
  'agent/list': { effect: 'read' },
  'agent/observe': { effect: 'read', lane: 'observation' },
  'agent/observeCancel': { effect: 'connection_local', lane: 'control' },
  'agent/artifactRead': { effect: 'read' },
  'agent/deliveryRead': { effect: 'read' },
  'agent/deliveryLocate': { effect: 'read' },
  'agent/sendMessage': { effect: 'side_effecting' },
  // Waiting observes its captured activation; a lost response cannot mutate it.
  // The client never automatically retries reads or mutations.
  'agent/wait': { effect: 'read', unbounded: true },
  'job/cancel': { effect: 'side_effecting', lane: 'control' },
  'agent/status': { effect: 'read' },
  'agent/interrupt': { effect: 'side_effecting', lane: 'control' },
  // Negotiation and subscriptions die with this connection; neither changes
  // authoritative product/runtime state. Re-establish them after reconnect.
  initialize: { effect: 'connection_local' },
  'server/info': { effect: 'read' },
  'server/diagnostics': { effect: 'read' },
  'session/list': { effect: 'read' },
  'session/exportPrepare': { effect: 'connection_local' },
  'session/summary': { effect: 'read' },
  // Durable identity creation performs no runtime/MCP preparation.
  'thread/tools/stage': { effect: 'connection_local', lane: 'metadata' },
  'thread/tools/abort': { effect: 'connection_local', lane: 'metadata' },
  'thread/tools/read': { effect: 'read', lane: 'metadata' },
  'thread/read': {effect:'read',lane:'metadata'},
  'thread/loaded/list': {effect:'read',lane:'metadata'},
  'thread/list': {effect:'read',lane:'metadata'},
  'thread/name/set': {effect:'side_effecting',lane:'metadata'},
  'thread/archive': {effect:'side_effecting',lane:'metadata'},
  'thread/unarchive': {effect:'side_effecting',lane:'metadata'},
  'thread/start': { effect: 'side_effecting', lane: 'metadata' },
  // Exact inert metadata needed before submission intent and attachment.
  'session/read': { effect: 'read', lane: 'metadata' },
  'session/name': { effect: 'side_effecting' },
  'session/tree': { effect: 'read' },
  'session/node': { effect: 'read' },
  'session/nodeValueRead': { effect: 'read' },
  'session/nodeOriginHistory': { effect: 'read' },
  'session/boundaries': { effect: 'read' },
  'session/messageBoundary': { effect: 'read' },
  'session/messageVersions': { effect: 'read' },
  'thread/fork': { effect: 'side_effecting' },
  'session/branch': { effect: 'side_effecting' },
  'session/deletePreview': { effect: 'read' },
  'session/delete': { effect: 'side_effecting' },
  'session/recoverDeletion': { effect: 'side_effecting' },
  // Native initialization and its submission-triggered deadline own this wait.
  // Before submission an attachment may legitimately remain pending indefinitely.
  'thread/resume': { effect: 'side_effecting', lane: 'attachment', unbounded: true },
  // First Send must reach native while its attachment is still preparing.
  'session/submissionIntent': { effect: 'side_effecting', lane: 'control' },
  'session/retryInitialization': { effect: 'side_effecting', lane: 'control' },
  'session/detach': { effect: 'side_effecting', lane: 'control' },
  'session/checkpoint': { effect: 'read' },
  'configuration/sourceValueRead': { effect: 'read' },
  'configuration/sourcePage': { effect: 'read' },
  'session/attachmentStatus': { effect: 'read' },
  'session/editorRead': { effect: 'read' },
  'conversation/contentRead': { effect: 'read' },
  'conversation/checkpointPage': { effect: 'read' },
  'conversation/checkpointValueRead': { effect: 'read' },
  'conversation/workflowRunSnapshotHeader': { effect: 'read' },
  'conversation/workflowRunSnapshotChunk': { effect: 'read' },
  'conversation/workflowTraceNode': { effect: 'read' },
  'session/workflowRunSnapshotHeader': { effect: 'read' },
  'session/workflowRunSnapshotChunk': { effect: 'read' },
  'session/workflowTraceNode': { effect: 'read' },
  'session/subscribe': { effect: 'connection_local' },
  'turn/start': { effect: 'side_effecting' },
  'turn/steer': { effect: 'side_effecting' },
  'inbound/submissionLookup': {effect:'read'},
  'inbound/queue': { effect: 'side_effecting' },
  'inbound/edit': { effect: 'side_effecting' },
  'inbound/remove': { effect: 'side_effecting' },
  'inbound/steer': { effect: 'side_effecting' },
  'turn/interrupt': { effect: 'side_effecting', lane: 'control' },
  'session/resourcesUpload': { effect: 'connection_local' },
  'session/inputsWrite': { effect: 'side_effecting' },
  'session/settings': { effect: 'read', lane: 'metadata' },
  'session/settingsValueRead': { effect: 'read' },
  'session/configuration': { effect: 'read' },
  'session/configurationValueRead': { effect: 'read' },
  'configuration/reconcile': { effect: 'side_effecting' },
} satisfies Record<MethodName, MethodPolicy>);

/** What a lost response to this exact request may mean. */
export function requestEffect(request: Request1): MethodEffect {
  const policy = METHOD_POLICY[request.method];
  return policy.readWhen?.(request) ? 'read' : policy.effect;
}

/** The bounded client lane one method occupies. */
export function requestLane(method: MethodName): RequestLane {
  return METHOD_POLICY[method].lane ?? 'rpc';
}

/** Whether one method's response is bounded by the ordinary RPC deadline. */
export function hasResponseDeadline(method: MethodName): boolean {
  return METHOD_POLICY[method].unbounded !== true;
}
