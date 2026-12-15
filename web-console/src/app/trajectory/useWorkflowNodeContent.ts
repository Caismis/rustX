import { useRef, useState } from 'react';
import { useReadSnapshot } from '../useReadSnapshot';
import type { InspectableDisplayItem, TrajectoryFacet } from './layout';
import { readTraceSource, readWorkflowNodeBody, runWithCutRecovery } from '../../client/trace-content';
import { traceReaderIdentity, type TraceFieldReader } from '../../client/trace';
import { classifyTraceError, isReplacedScopeError, rawTraceErrorDetail, type TraceReadErrorKind } from '../../client/trace-errors';

export function useWorkflowNodeContent(item: InspectableDisplayItem, facet: TrajectoryFacet) {
  const [retryCount, setRetryCount] = useState(0);
  const source = item.type === 'WorkflowNode' ? item.workflowSource : undefined;
  const node = item.type === 'WorkflowNode' ? item.workflowNode : undefined;
  const fields = !node ? [] : facet === 'schema' ? [['definition', node.definition] as const]
    : facet === 'input' ? [['input', node.input] as const]
    : facet === 'output' ? [['output', node.output] as const]
    : facet === 'overview' ? [['input', node.input] as const, ['output', node.output] as const] : [];
  const owner = JSON.stringify([source?.cut.conversation_id, source?.cut.activation_id, node?.id, fields]);
  const identity = JSON.stringify([owner, source?.cut, retryCount]);
  const latest = useRef({ identity, reader: source?.reader });
  latest.current = { identity, reader: source?.reader };

  const state = useReadSnapshot<{
    identity: string;
    owner: string;
    reader?: TraceFieldReader;
    values?: Record<string, unknown>;
    error?: string;
    errorKind?: TraceReadErrorKind;
  }>((signal, publish, previous) => {
    if (!source || !node) return;
    const current = () => !signal.aborted && latest.current.identity === identity && latest.current.reader === source.reader;
    void runWithCutRecovery(
      { cut: source.cut, reader: source.reader },
      current,
      async ({ cut, reader }) => {
        const entries = await Promise.all(
          fields
            .filter(([, field]) => field != null)
            .map(async ([key, field]) => {
              const read = key === 'definition' ? readTraceSource : readWorkflowNodeBody;
              return [key, await read(reader, cut, field!, current)] as const;
            }),
        );
        return Object.fromEntries(entries);
      },
      source.root.id,
    ).then(({ result: values }) => {
      if (current()) publish({ identity, owner, reader: source.reader, values });
    }).catch(error => {
      if (current() && !isReplacedScopeError(error)) {
        publish({
          identity,
          owner,
          reader: source.reader,
          values: previous?.owner === owner ? previous.values : undefined,
          error: rawTraceErrorDetail(error),
          errorKind: classifyTraceError(error),
        });
      }
    });
  }, [owner, traceReaderIdentity(source?.reader)], Boolean(source && node), `${identity}:${traceReaderIdentity(source?.reader)}`);

  const retry = () => setRetryCount(count => count + 1);
  if (state?.identity === identity && state.reader === source?.reader) return { ...state, retry };
  // Keep an already read body during a cut renewal only while its native
  // owner, exact selectors and reader still match. Never retain an old error.
  return state?.owner === owner && state.reader === source?.reader && state.values
    ? { ...state, error: undefined, errorKind: undefined, retry }
    : { retry, values: undefined, error: undefined, errorKind: undefined };
}
