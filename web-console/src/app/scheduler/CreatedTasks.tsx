import { useReadSnapshot } from '../useReadSnapshot';
import type { ForegroundToolExecution } from '../../../../protocol/app-server/v91';
import { ContentCache } from '../../../../protocol/app-server/content-cache';
import { canonicalLocatorKey } from '../../../../protocol/app-server/content-identity';
import { readContentText } from '../../client/content-text';
import { useContentSource, observationSourceIdentity } from '../agent/ObservationSource';
import { readToolOccurrence } from '../agent/tool-source';
import { Button } from '@/components/ui/button';
import { IconClockOutline16 } from '../../presentation/primitives/icons';
import { useTaskCopy } from './copy';
import { useTaskNavigation } from './SessionTasks';
import { taskRef, useTaskCatalog } from './model';
import { schedCss } from './schedCss';

/** Tool results are opaque JSON. Only native string identities can link to the catalog. */
export function createdReceipt(raw: string) {
  let value: unknown;
  try { value = JSON.parse(raw); } catch { return; }
  if (!value || typeof value !== 'object' || !('kind' in value) || value.kind !== 'rrule'
    || !('id' in value) || typeof value.id !== 'string' || !value.id
    || !('title' in value) || typeof value.title !== 'string'
    || !('rrule' in value) || typeof value.rrule !== 'string') return;
  return { id: value.id, title: value.title, rrule: value.rrule };
}

export function CreatedTasks({ tools }: { tools: readonly ForegroundToolExecution[] }) {
  const { source, read } = useContentSource(), navigation = useTaskNavigation();
  if (!source || !navigation || 'target' in source && source.agentId) return null;
  const unique = new Map(tools.filter(tool => tool.tool_id === 'native.schedule_create'
    && (tool.committed_result?.status.type === 'success' || tool.committed_result_deferred))
    .map(tool => [canonicalLocatorKey(tool.occurrence.locator) + ':' + tool.block_index, tool]));
  return <>{[...unique].map(([key, tool]) => <CreatedTask key={key} tool={tool} source={source} read={read}/>)}</>;
}
function CreatedTask({ tool, source, read }: {
  tool: ForegroundToolExecution;
  source: NonNullable<ReturnType<typeof useContentSource>['source']>;
  read: ReturnType<typeof useContentSource>['read'];
}) {
  const navigation = useTaskNavigation();
  const t = useTaskCopy();
  const identity = JSON.stringify([observationSourceIdentity(source), tool.occurrence, tool.result_metadata_ref, tool.committed_result_deferred, tool.state.arguments]);
  const receipt = useReadSnapshot<ReturnType<typeof createdReceipt>>((signal, publish) => {
    if (!source.owned()) return;
    const current = () => !signal.aborted && source.owned();
    const cache = new ContentCache((ref, offset, _max, owned) => read(ref, offset, owned));
    void (async () => {
      const original = await readToolOccurrence(source, tool.occurrence.locator, tool.block_index, current, !!source.historyFrozen);
      if (original.tool.tool_id !== 'native.schedule_create' || original.tool.committed_result?.status.type !== 'success') return;
      const binding = original.content.find(binding => binding.path.join('.') === 'committed_result.content.0.value');
      const inline = original.tool.committed_result.content?.find(block => block.type === 'json');
      const raw = binding ? await readContentText(cache, binding.content_ref, current) : JSON.stringify(inline?.value ?? null);
      const receipt = createdReceipt(raw);
      if (receipt && current()) publish(receipt);
    })().catch(() => { /* A missing canonical result never becomes a creation claim. */ });
    signal.addEventListener('abort', () => cache.clear(), { once: true });
  }, [identity, read, source.client]);
  const { records } = useTaskCatalog(source.client, !!receipt);
  if (!receipt) return null;
  const record = records.find(row => row.id === receipt.id);
  return <article className={schedCss.created} aria-label={t('task.created')}><IconClockOutline16/>
    <div><strong>{record?.title || receipt.title || t('task.created')}</strong><small>{record?.rrule ?? receipt.rrule}</small></div>
    <Button variant="ghost" size="sm" disabled={!record} onClick={() => record && navigation?.openTask(taskRef(record), record.title)}>{t('task.open')}</Button>
  </article>;
}
