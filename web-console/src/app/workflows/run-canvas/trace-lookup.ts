import type {
  AttachmentTarget,
  CheckpointReadCut,
  TraceRecord,
  WorkflowRunId,
} from '../../../../../protocol/app-server/v102';
import type { AppServerClient } from '../../../client/app-server';
import { TraceScopeReplacedError } from '../../../client/errors';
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
  readonly recover?: TraceFieldReader['recover'];
}): TraceFieldReader {
  const { client, target, agentId, nodeId, expectedConversationId, expectedActivationId, owned, recover } = options;
  const validateCut = (cut: CheckpointReadCut, callerCurrent: () => boolean) => {
    if (!owned() || !callerCurrent()
      || cut.conversation_id !== expectedConversationId
      || (cut.activation_id ?? null) !== expectedActivationId) {
      throw new TraceScopeReplacedError('Trace field scope was replaced.');
    }
  };
  if (!agentId) {
    const resolvedNode = nodeId ?? client.getSnapshot().views[target.session_id]?.nodeId ?? null;
    return {
      value: async (cut, field, offset, callerCurrent) => {
        validateCut(cut, callerCurrent);
        const result = await client.request(
          {
            method: 'session/traceValueRead',
            params: {
              session_id: target.session_id,
              node_id: resolvedNode,
              cut,
              domain: field.domain,
              item_offset: field.item_offset,
              path: field.path,
              offset,
              max_bytes: 65536,
            },
          },
          'checkpoint_value_chunk',
          undefined,
          () => owned() && callerCurrent(),
        );
        validateCut(cut, callerCurrent);
        return result.chunk;
      },
      content: async (cut, reference, offset, callerCurrent) => {
        validateCut(cut, callerCurrent);
        if (reference.conversation_id !== cut.conversation_id && reference.conversation_id !== cut.source_cut?.read?.conversation_id) {
          throw new Error('Trace content source changed.');
        }
        const result = await client.request(
          {
            method: 'session/traceContentRead',
            params: {
              session_id: target.session_id,
              node_id: resolvedNode,
              cut,
              content_ref: reference,
              offset,
              max_bytes: 65536,
            },
          },
          'content_chunk',
          undefined,
          () => owned() && callerCurrent(),
        );
        validateCut(cut, callerCurrent);
        return result.chunk;
      },
      page: async (cut, domain, offset, callerCurrent, limit = 32) => {
        validateCut(cut, callerCurrent);
        const result = await client.request(
          {
            method: 'session/tracePage',
            params: { session_id: target.session_id, node_id: resolvedNode, cut, domain, offset, limit },
          },
          'checkpoint_page',
          undefined,
          () => owned() && callerCurrent(),
        );
        validateCut(cut, callerCurrent);
        return result.page;
      },
      workflowNode: async (cut, instance, callerCurrent) => {
        validateCut(cut, callerCurrent);
        const result = await client.request(
          {
            method: 'session/workflowTraceNode',
            params: { session_id: target.session_id, node_id: resolvedNode, cut, instance },
          },
          'workflow_trace_node',
          undefined,
          () => owned() && callerCurrent(),
        );
        validateCut(cut, callerCurrent);
        return result.node ?? null;
      },
      ...(recover ? { recover } : {}),
    };
  }
  return {
    value: async (cut, field, offset, callerCurrent) => {
      validateCut(cut, callerCurrent);
      const result = await client.request(
        {
          method: 'conversation/checkpointValueRead',
          params: {
            target,
            agent_id: agentId,
            cut,
            domain: field.domain,
            item_offset: field.item_offset,
            path: field.path,
            offset,
            max_bytes: 65536,
          },
        },
        'checkpoint_value_chunk',
        undefined,
        () => owned() && callerCurrent(),
      );
      validateCut(cut, callerCurrent);
      return result.chunk;
    },
    content: async (cut, reference, offset, callerCurrent) => {
      validateCut(cut, callerCurrent);
      if (reference.conversation_id !== cut.conversation_id) {
        throw new Error('Trace content source changed.');
      }
      return client.reads.readContent(target, agentId, reference, offset, () => owned() && callerCurrent());
    },
    page: async (cut, domain, offset, callerCurrent, limit = 32) => {
      validateCut(cut, callerCurrent);
      const result = await client.request(
        {
          method: 'conversation/checkpointPage',
          params: { target, agent_id: agentId, cut, domain, offset, limit },
        },
        'checkpoint_page',
        undefined,
        () => owned() && callerCurrent(),
      );
      validateCut(cut, callerCurrent);
      return result.page;
    },
    workflowNode: async (cut, instance, callerCurrent) => {
      validateCut(cut, callerCurrent);
      const result = await client.request(
        {
          method: 'conversation/workflowTraceNode',
          params: { target, agent_id: agentId, cut, instance },
        },
        'workflow_trace_node',
        undefined,
        () => owned() && callerCurrent(),
      );
      validateCut(cut, callerCurrent);
      return result.node ?? null;
    },
    ...(recover ? { recover } : {}),
  };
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
  const recover: TraceFieldReader['recover'] = async (_expiredCut, callerCurrent) => {
    const fresh = await resolveWorkflowTraceForRun({
      ...options,
      owned: () => readOwned() && callerCurrent(),
    });
    return fresh ? { cut: fresh.traceCut, reader: fresh.traceReader } : undefined;
  };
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
      recover,
    }),
  };
}
