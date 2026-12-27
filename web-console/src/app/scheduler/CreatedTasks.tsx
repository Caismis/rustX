import { useReadSnapshot } from '../useReadSnapshot';
import type { CodeModeChild, ForegroundToolExecution, ToolResultContent } from '../../../../protocol/app-server/v105';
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
    })().catch(() => {  });
    signal.addEventListener('abort', () => cache.clear(), { once: true });
  }, [identity, read, source.client]);
  return <CreationCard receipt={receipt} source={source}/>;
}

export function CreatedScriptTasks({ rows, header }: { rows: readonly CodeModeChild[]; header?: ToolResultContent }) {
  const { source } = useContentSource(), navigation = useTaskNavigation();
  if (!source || !navigation || !source.owned() || 'target' in source && source.agentId) return null;
  const cards = new Map<string, ReturnType<typeof createdReceipt>>();
  // Only Code Mode can emit a JSON header. Script outputs are text or images.
  const receipts = header?.type === 'json' ? header.value.native_receipts : undefined;
  if (receipts && typeof receipts === 'object') {
    for (const item of Object.values(receipts)) {
      if (item?.tool_id !== 'native.schedule_create') continue;
      const id = item.result?.id;
      if (typeof id === 'string' && id) cards.set(id, { id, title: '', rrule: '' });
    }
  }
  for (const child of rows) {
    if (child.tool_id !== 'native.schedule_create' || child.state.type !== 'settled'
      || child.state.status.type !== 'success' || child.result?.status.type !== 'success') continue;
    const block = child.result.content?.find(value => value.type === 'json');
    const receipt = block && createdReceipt(JSON.stringify(block.value));
    if (receipt) cards.set(receipt.id, receipt);
  }
  return <>{[...cards].map(([id, receipt]) => <CreationCard key={id} source={source} receipt={receipt}/>)}</>;
}

function CreationCard({ source, receipt }: {
  source: NonNullable<ReturnType<typeof useContentSource>['source']>;
  receipt: ReturnType<typeof createdReceipt>;
}) {
  const navigation = useTaskNavigation(), t = useTaskCopy();
  const { records } = useTaskCatalog(source.client, !!receipt);
  if (!receipt) return null;
  const record = records.find(row => row.id === receipt.id);
  return <article className={schedCss.created} aria-label={t('task.created')}><IconClockOutline16/>
    <div><strong>{record?.title || receipt.title || t('task.created')}</strong><small>{record?.rrule ?? receipt.rrule}{record && <> · {t(record.status === 'paused' ? 'status.paused' : record.status === 'active' ? 'status.active' : 'status.completed')}</>}</small></div>
    <Button variant="ghost" size="sm" disabled={!record} onClick={() => record && navigation?.openTask(taskRef(record), record.title)}>{t('task.open')}</Button>
  </article>;
}
