import type { SourceScope, WorkflowToolCatalog, WorkflowToolCatalogCursor, WorkflowToolSource } from './v88.ts';

export type ToolCatalogPage = (source?: string, cursor?: WorkflowToolCatalogCursor | null, owner?: SourceScope,
  signal?: AbortSignal, refresh?: boolean) => Promise<WorkflowToolCatalog>;

/** Publish one complete snapshot. A continuation is only valid within its native version and domain. */
export async function readToolCatalog(port: { toolCatalog: ToolCatalogPage }, source?: string, owner?: SourceScope,
  { owns = () => true, signal, refresh }: { owns?: () => boolean; signal?: AbortSignal; refresh?: boolean } = {}) {
  const sources: WorkflowToolSource[] = [];
  let cursor: WorkflowToolCatalogCursor | undefined;
  do {
    signal?.throwIfAborted();
    if (!owns()) throw new Error('Tool catalog request superseded');
    const page = await port.toolCatalog(source, cursor, owner, signal, refresh && !cursor ? true : undefined);
    signal?.throwIfAborted();
    if (!owns()) throw new Error('Tool catalog request superseded');
    const next = page.next ?? undefined;
    if (next && (!source || !next.version || !next.domain || !Number.isSafeInteger(next.offset) || next.offset <= (cursor?.offset ?? 0)
      || cursor && (next.version !== cursor.version || next.domain !== cursor.domain))) throw new Error('Invalid Tool catalog continuation');
    const first = page.sources[0];
    if (source !== undefined && (page.sources.length !== 1 || first?.source_id !== source || owner && first.scope !== owner)) {
      throw new Error('Mismatched Tool catalog source');
    }
    for (const item of page.sources) {
      const prior = cursor && sources[0];
      if (prior) {
        if (item.scope !== prior.scope || item.kind !== prior.kind || item.state !== 'listed' || prior.state !== 'listed') throw new Error('Mismatched Tool catalog continuation');
        prior.tools.push(...item.tools);
      } else sources.push({ ...item, tools: [...item.tools] });
    }
    cursor = next;
  } while (cursor);
  return { sources };
}

