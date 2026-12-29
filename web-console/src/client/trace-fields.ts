import type { AttachmentTarget, CheckpointReadCut, ObservationReadCut } from '../../../protocol/app-server/v108';
import { checkpointReadCutKey, entryReadCut, sameEntryReadCut } from '../../../protocol/app-server/content-identity';
import type { ConnectionRequest } from './contracts';
import { TraceScopeReplacedError } from './errors';
import type { TraceFieldReader } from './trace';

type Owner = { target: AttachmentTarget; agent_id: string; activation_id: string }
  | { session_id: string; node_id: string | null; entry?: ObservationReadCut };

export function committedFields(request: ConnectionRequest, owner: Owner, conversation: string, owned: () => boolean, scope?: string): TraceFieldReader {
  const activation = 'target' in owner ? owner.activation_id : null;
  const route = 'target' in owner
    ? { child: true as const, params: { target: owner.target, agent_id: owner.agent_id } }
    : { child: false as const, params: { session_id: owner.session_id, node_id: owner.node_id } };
  const entry = 'entry' in owner ? owner.entry : undefined;
  async function read<T>(cut: CheckpointReadCut, owns: () => boolean, operation: (current: () => boolean) => Promise<T>) {
    const current = () => owned() && owns();
    if (!current() || cut.conversation_id !== conversation || (cut.activation_id ?? null) !== activation
      || entry && !sameEntryReadCut(cut.source_cut, entry)) throw new TraceScopeReplacedError(route.child ? 'Child Trace field scope was replaced.' : 'Trace field source was replaced.');
    const result = await operation(current);
    if (!current()) throw new TraceScopeReplacedError('Trace view was replaced.');
    return result;
  }
  return {
    scope,
    value: (cut, field, offset, owns) => read(cut, owns, async current => {
      const range = { domain: field.domain, item_offset: field.item_offset, path: field.path, offset, max_bytes: 65_536 };
      const result = await request(route.child
        ? { method: 'conversation/checkpointValueRead', params: { ...route.params, cut, ...range } }
        : entry
          ? { method: 'session/historyValueRead', params: { ...route.params, cut: entryReadCut(entry), ...range } }
          : { method: 'session/traceValueRead', params: { ...route.params, cut, ...range } },
      'checkpoint_value_chunk', undefined, current);
      return result.chunk;
    }),
    content: (cut, content_ref, offset, owns) => read(cut, owns, async current => {
      if (content_ref.conversation_id !== conversation && (route.child || content_ref.conversation_id !== cut.source_cut?.read.conversation_id)) {
        throw Error('Trace content source changed.');
      }
      const range = { content_ref, offset, max_bytes: 65_536 };
      const result = await request(route.child
        ? { method: 'conversation/contentRead', params: { ...route.params, ...range } }
        : entry
          ? { method: 'session/historyContentRead', params: { ...route.params, cut: entryReadCut(entry), ...range } }
          : { method: 'session/traceContentRead', params: { ...route.params, cut, ...range } },
      'content_chunk', undefined, current);
      return result.chunk;
    }),
    page: (cut, domain, offset, owns, limit = 32) => read(cut, owns, async current => {
      const range = { domain, offset, limit };
      const { page } = await request(route.child
        ? { method: 'conversation/checkpointPage', params: { ...route.params, cut, ...range } }
        : entry
          ? { method: 'session/historyPage', params: { ...route.params, cut: entryReadCut(entry), ...range } }
          : { method: 'session/tracePage', params: { ...route.params, cut, ...range } },
      'checkpoint_page', undefined, current);
      if (page.domain !== domain || page.read_cut.conversation_id !== conversation || (page.read_cut.activation_id ?? null) !== activation
        || (entry ? !sameEntryReadCut(page.read_cut.source_cut, entry)
        : checkpointReadCutKey(page.read_cut) !== checkpointReadCutKey(cut))) throw Error('Original page source changed.');
      return page;
    }),
    workflowNode: (cut, instance, owns) => read(cut, owns, async current => {
      const result = await request(route.child
        ? { method: 'conversation/workflowTraceNode', params: { ...route.params, cut, instance } }
        : { method: 'session/workflowTraceNode', params: { ...route.params, cut, instance } },
      'workflow_trace_node', undefined, current);
      return result.node ?? null;
    }),
  };
}
