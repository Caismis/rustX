import type {
  AttachmentTarget,
  CheckpointReadCut,
  TraceRecord,
  WorkflowRunId,
} from '../../../../../protocol/app-server/v108';
import type { AppServerClient } from '../../../client/app-server';
import { committedFields } from '../../../client/trace-fields';
import type { TraceFieldReader } from '../../../client/trace';

export interface ResolvedWorkflowTraceContext {
  readonly traceRoot: TraceRecord;
  readonly traceCut: CheckpointReadCut;
  readonly traceReader: TraceFieldReader;
}

export type TraceContextStatus = 'loading' | 'ready' | 'unavailable' | 'error';

export function createScopedTraceReader(options: {
  readonly client: AppServerClient;
  readonly target: AttachmentTarget;
  readonly agentId?: string;
  readonly nodeId?: string | null;
  readonly expectedConversationId: string;
  readonly expectedActivationId: string | null;
  readonly owned: () => boolean;
}): TraceFieldReader {
  const { client, target, agentId, nodeId, expectedConversationId, expectedActivationId, owned } = options;
  const request = client.request.bind(client);
  if (agentId) {
    if (!expectedActivationId) throw Error('Workflow activation is unavailable.');
    return committedFields(request, { target, agent_id: agentId, activation_id: expectedActivationId }, expectedConversationId, owned);
  }
  const node_id = nodeId ?? client.getSnapshot().views[target.session_id]?.nodeId ?? null;
  return committedFields(request, { session_id: target.session_id, node_id }, expectedConversationId, owned);
}

/** Resolve an admitted run through the native index, including old runs and
 * IDs omitted from bounded inline headers. The returned root, cut and reader
 * form one inspection source; no unrelated history or values are scanned. */
export async function resolveWorkflowTraceForRun(options: {
  readonly client: AppServerClient;
  readonly attachmentTarget: AttachmentTarget;
  readonly agentId?: string;
  readonly expectedConversationId: string;
  readonly expectedActivationId: string | null;
  readonly runId: WorkflowRunId;
  readonly owned: () => boolean;
  readonly readOwned: () => boolean;
}): Promise<ResolvedWorkflowTraceContext | null> {
  const { client, attachmentTarget, agentId, expectedConversationId, expectedActivationId, runId, owned, readOwned } = options;
  if (!owned()) return null;
  if (runId.conversation_id !== expectedConversationId) throw Error('Workflow run conversation changed.');
  const { location } = await client.request(
    agentId
      ? { method: 'agent/traceLocateWorkflow', params: { target: attachmentTarget, agent_id: agentId, run_id: runId } }
      : { method: 'session/traceLocateWorkflow', params: { target: attachmentTarget, run_id: runId } },
    'trace_workflow_location',
    undefined,
    owned,
  );
  if (!owned() || !location) return null;
  const cut = location.page.read_cut;
  const root = location.page.records.find(record => record.id === location.record_id);
  if (!cut || cut.conversation_id !== expectedConversationId
    || (cut.activation_id ?? null) !== expectedActivationId
    || root?.kind !== 'workflow'
    || !root.collections.some(collection => collection.domain.endsWith('.workflow.nodes'))) {
    throw Error('Original Workflow trace inspection source changed.');
  }
  return {
    traceRoot: root,
    traceCut: cut,
    traceReader: createScopedTraceReader({
      client,
      target: attachmentTarget,
      agentId,
      expectedConversationId,
      expectedActivationId,
      owned: readOwned,
    }),
  };
}
