import { checkpointReadCutKey } from './content-identity.ts';
import type { CheckpointPage, CheckpointPageItem, CheckpointReadCut, CollectionFrontier, ForegroundToolExecution } from './v100.ts';

export const liveDomains = { blocks: 'attempt.in_flight.blocks', calls: 'attempt.foreground' } as const;

export function liveContinuations(collections: CollectionFrontier[]) {
  return collections.filter(row => row.next_offset != null &&
    (row.domain === liveDomains.blocks || row.domain === liveDomains.calls));
}

export function liveItemLabel(item: CheckpointPageItem) {
  const tool = item.value as Partial<ForegroundToolExecution> | undefined;
  const name = typeof tool?.name === 'string' ? tool.name : undefined;
  return [item.identity, name, tool?.state?.type].filter(Boolean).join(' · ');
}

export function validateLivePage(page: CheckpointPage, cut: CheckpointReadCut, frontier: CollectionFrontier, offset: number) {
  const canonical = frontier.domain === liveDomains.calls && cut.canonical_foreground;
  const end = offset + page.items.length;
  if (page.domain !== frontier.domain || page.total !== frontier.total || page.cursor !== cut.revision ||
      checkpointReadCutKey(page.read_cut) !== checkpointReadCutKey(cut) ||
      !page.items.length || page.items.length > 32 || new Set(page.items.map(item => item.identity)).size !== page.items.length ||
      page.next_offset != null && (!Number.isSafeInteger(Number(page.next_offset)) || Number(page.next_offset) <= offset) ||
      canonical && page.items.some((item, index) => !Number.isSafeInteger(Number(item.offset)) ||
        (index ? Number(item.offset) <= Number(page.items[index - 1]!.offset) : Number(item.offset) < offset)) ||
      !canonical && (end > Number(page.total) || page.items.some((item, i) => item.offset !== String(offset + i)) ||
        (page.next_offset ?? null) !== (end < Number(page.total) ? String(end) : null))) {
    throw new Error('Invalid live continuation page.');
  }
}
