import { useMemo, useRef, useState } from 'react';
import { useReadSnapshot } from '../useReadSnapshot';
import { checkpointReadCutKey } from '../../../../protocol/app-server/content-identity';
import { validateCanonicalInspectionPage } from '../../../../protocol/app-server/trace-inspection';
import { runWithCutRecovery } from '../../client/trace-content';
import { traceReaderIdentity, traceReaderScope, type TraceCache } from '../../client/trace';
import { classifyTraceError, isReplacedScopeError, rawTraceErrorDetail, type TraceReadErrorKind } from '../../client/trace-errors';
import type { TraceRecord } from '../../../../protocol/app-server/v96';
import { workflowCollection, type WorkflowNodes, type WorkflowTraceNode } from './workflow';

type WorkflowStateMap = Record<string, { key: string; epoch: number; value: WorkflowNodes }>;

/** All admitted visits, including loop bodies, paged at the original native cut. */
export function useWorkflowNodes(cache: TraceCache, roots: readonly TraceRecord[], opened: ReadonlySet<string>) {
  const [retries, setRetries] = useState<Record<string, number>>({});
  const selected = roots.filter(root => opened.has(root.id));
  const cutOf = (root: TraceRecord) => cache.details[root.id]?.page?.read_cut ?? cache.readCuts?.[root.id];
  const readerOf = (root: TraceRecord) => cache.details[root.id]?.reader ?? cache.fields;
  const keys = selected.map(root => {
    const rootReader = readerOf(root);
    return [root.id, JSON.stringify([cache.epoch, root.id, cutOf(root), workflowCollection(root), retries[root.id] ?? 0,
      rootReader ? traceReaderScope(rootReader) : null])] as const;
  });
  const signature = JSON.stringify(keys), reader = cache.fields;
  const readers = new Map(selected.map(root => [root.id, readerOf(root)] as const));
  const latest = useRef({ signature, reader, readers });
  latest.current = { signature, reader, readers };
  const stateRef = useRef<WorkflowStateMap>({});

  const readerVersion = [traceReaderIdentity(reader), ...selected.map(root => traceReaderIdentity(readers.get(root.id)))].join(',');
  const snapshot = useReadSnapshot<WorkflowStateMap>((signal, publish) => {
    const current = (rootId: string, rootReader: ReturnType<typeof readerOf>) =>
      !signal.aborted && latest.current.signature === signature && latest.current.readers.get(rootId) === rootReader;
    const pruned: WorkflowStateMap = Object.fromEntries(
      Object.entries(stateRef.current).filter(([id]) => selected.some(root => root.id === id)),
    );
    stateRef.current = pruned;
    if (selected.length === 0) {
      publish(pruned);
      return;
    }
    const updateEntry = (rootId: string, entry: WorkflowStateMap[string]) => {
      stateRef.current = { ...stateRef.current, [rootId]: entry };
      publish(stateRef.current);
    };
    for (const root of selected) {
      const key = keys.find(([id]) => id === root.id)![1];
      const entry = stateRef.current[root.id];
      const rootReader = readers.get(root.id);
      const previous = entry?.epoch === cache.epoch && entry.value.reader === rootReader ? entry : undefined;
      if (previous?.key === key && !previous.value.error && !previous.value.loading && previous.value.reader === rootReader) continue;
      const cut = cutOf(root), collection = workflowCollection(root);
      if (!rootReader || !cut || !collection) continue;
      const owns = () => current(root.id, rootReader);
      const publishNodes = (nodes: WorkflowTraceNode[], loading: boolean, activeCut = cut, activeReader = rootReader, error?: string, errorKind?: TraceReadErrorKind) => {
        if (owns()) {
          updateEntry(root.id, { key, epoch: cache.epoch, value: { root, nodes, cut: activeCut, reader: activeReader, loading, error, errorKind } });
        }
      };
      const retain = (loading: boolean, error?: string, errorKind?: TraceReadErrorKind) => {
        if (!previous) { publishNodes([], loading, cut, rootReader, error, errorKind); return; }
        // A refresh keeps the complete admitted snapshot and its own sources.
        // An old node's selectors must never be read at the replacement cut.
        if (owns()) {
          updateEntry(root.id, { key, epoch: cache.epoch, value: { ...previous.value, loading, error, errorKind } });
        }
      };
      retain(collection.total !== '0');
      void runWithCutRecovery(
        { cut, reader: rootReader },
        owns,
        async ({ cut: activeCut, reader: activeReader }) => {
          const nodes: WorkflowTraceNode[] = [], ids = new Set<string>();
          let offset: number | null = collection.total === '0' ? null : 0;
          while (offset !== null) {
            const page = await activeReader.page(activeCut, collection.domain, offset, owns);
            if (!owns()) return nodes;
            if (page.domain !== collection.domain || checkpointReadCutKey(page.read_cut) !== checkpointReadCutKey(activeCut) || page.total !== collection.total) {
              throw Error('Original Workflow node page changed.');
            }
            validateCanonicalInspectionPage(page, offset, collection.total, true);
            for (const item of page.items) {
              const node = item.value as WorkflowTraceNode | null;
              if (!node || typeof node.id !== 'string' || ids.has(node.id) || !node.instance || typeof node.instance.node !== 'string' || !node.state || !node.timing) {
                throw Error('Original Workflow node header is unavailable.');
              }
              ids.add(node.id); nodes.push(node);
            }
            offset = page.next_offset == null ? null : Number(page.next_offset);
          }
          return nodes;
        },
        root.id,
      ).then(({ result: nodes, state: finalState }) => {
        // Publish a cut atomically: a partial prefix would remove selected
        // visits on later pages and cause selection to migrate to a sibling.
        publishNodes(nodes, false, finalState.cut, finalState.reader);
      }).catch(error => {
        if (owns() && !isReplacedScopeError(error)) {
          retain(false, rawTraceErrorDetail(error), classifyTraceError(error));
        }
      });
    }
  }, [cache.epoch], selected.length > 0, `${signature}:${readerVersion}`);

  const state = snapshot ?? stateRef.current;
  const nodes = useMemo(() => new Map(selected.flatMap(root => {
    const value = state[root.id]?.epoch === cache.epoch ? state[root.id]?.value : undefined;
    return value && value.reader === readers.get(root.id) ? [[root.id, value] as const] : [];
  })), [state, signature, reader]);

  return {
    nodes,
    retry: (id: string) => {
      // A retired error control cannot request work from a replacement reader.
      if (latest.current.signature !== signature || latest.current.reader !== reader || !nodes.get(id)?.error) return;
      setRetries(previous => ({ ...previous, [id]: (previous[id] ?? 0) + 1 }));
    },
  };
}
