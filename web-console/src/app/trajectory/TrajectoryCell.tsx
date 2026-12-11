import type { Translate } from '../../locale/translation';
import { useTranslation } from '../../locale/react';
import { READ_IMAGE_RECEIPT, READ_IMAGE_TOOL } from '../../bindings/tools';
/* Copyright (c) 2026 DeepSeek. MIT. Adapted from pinned Harness TrajectoryTable.tsx semantic cells; see PROVENANCE.md. */
import type { ReactNode } from 'react';
import type { TraceKind, TraceRecord } from '../../../../protocol/app-server/v89';
import { IconSettingsOutline16, IconSparkle16, IconUserOutline16 } from '../../presentation/primitives/icons';
import { Tooltip } from '../../presentation/primitives/Tooltip';
import { recordLabel, compactionOwnership, compactionModeLabel, type InspectableDisplayItem } from './layout';
import { markdownPreviewText } from '../../presentation/markdown/preview';
import { trajectoryCss } from './trajectoryCss';;
import { isWorkflowCall } from './workflow';
import { workflowStatus } from '../agent/workflow-state';
import { modelToolArgumentPreview } from './tool-arguments';

/** The ledger's role vocabulary: native kinds plus the two input cells. */
export type CellKind = TraceKind | 'system' | 'context' | 'workflow_node';

export function cellKind(item: InspectableDisplayItem): CellKind {
  return item.type === 'WorkflowNode' ? 'workflow_node' : item.type === 'SystemPromptCell' ? 'system' : item.type === 'ContextRow' ? 'context' : isWorkflowCall(item.record) ? 'workflow' : item.record.kind;
}

/** Role labels do not claim a Compaction committed. */
export function cellLabel(tx: Translate, kind: CellKind): string {
  return kind === 'compaction' ? tx('trajectory:copy.compaction') : tx(`trajectory:kind.${kind}`);
}

/** Failure states read as errors, as Harness marks a failed Tool or request. */
export function isErrorRecord(record: TraceRecord): boolean {
  return record.state === 'failed' || record.state === 'timed_out' || record.state === 'denied';
}

/** Compact labels for the kinds that share no Harness glyph. */
function narrowLabel(tx: Translate, kind: CellKind): string | undefined {
  switch (kind) {
    case 'workflow': return tx('trajectory:short.workflow');
    case 'workflow_node': return tx('trajectory:short.workflow-node');
    case 'interaction': return tx('trajectory:short.interaction');
    default: return undefined;
  }
}

function Glyph({ children }: { children: ReactNode }) {
  return <svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">{children}</svg>;
}

/** Same role glyphs as Harness. */
function CellIcon({ kind }: { kind: CellKind }) {
  switch (kind) {
    case 'system': return <IconSettingsOutline16 size={13} />;
    case 'user': return <IconUserOutline16 size={13} />;
    case 'assistant': return <IconSparkle16 size={13} />;
    case 'tool': return <Glyph><path d="M14 3.3a3.8 3.8 0 0 1-4.8 4.8l-5.1 5.1a1.6 1.6 0 1 1-2.3-2.3l5.1-5.1A3.8 3.8 0 0 1 11.7 1l-2.3 2.3 2.3 2.3L14 3.3Z" /></Glyph>;
    case 'compaction': return <Glyph><path d="m2.5 2.5 3.75 3.75M3 6.25h3.25V3" /><path d="m13.5 2.5-3.75 3.75M13 6.25H9.75V3" /><path d="m2.5 13.5 3.75-3.75M3 9.75h3.25V13" /><path d="m13.5 13.5-3.75-3.75M13 9.75H9.75V13" /></Glyph>;
    default: return <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" aria-hidden="true"><circle cx="8" cy="8" r="6.7" /><circle cx="8" cy="5.5" r=".85" fill="currentColor" stroke="none" /><path d="M8 7.75v3.4" strokeWidth="1.8" /></svg>;
  }
}

/** The Harness role tag: a word, or its glyph once the ledger is too narrow. */
export function KindTag({ kind, label: suppliedLabel }: { kind: CellKind; label?: string }) {
  const tx = useTranslation();
  const label = suppliedLabel ?? cellLabel(tx, kind);
  const short = narrowLabel(tx, kind);
  return <span className={trajectoryCss.kindSlot}>
    <span className={trajectoryCss.kindTag} data-role-kind={kind}>
      {short === undefined
        ? <Tooltip label={label} side="right"><span className={trajectoryCss.kindTagIcon} aria-hidden="true"><CellIcon kind={kind} /></span></Tooltip>
        : <span className={trajectoryCss.kindTagShort} aria-hidden="true">{short}</span>}
      <span className={trajectoryCss.kindTagLabel}>{label}</span>
    </span>
  </span>;
}

/** Harness's attachment summary for an input row: "Images ×2 · Files ×1". */
function attachmentSummary(tx: Translate, record: TraceRecord): string {
  const images = record.attachments.filter(artifact => artifact.image).length;
  const files = record.attachments.length - images;
  return [
    images > 0 ? tx('trajectory:layout.image-count', { count: images }) : undefined,
    files > 0 ? tx('trajectory:layout.file-attachments', { count: files }) : undefined,
  ].filter(Boolean).join(' · ');
}

function compactionText(tx: Translate, record: TraceRecord): string {
  if (record.compaction?.outcome !== 'committed') return recordLabel(tx, record);
  if (record.state === 'running') return tx('trajectory:layout.compacting');
  if (record.state === 'failed') return tx('trajectory:layout.compaction-failed');
  if (record.state !== 'completed') return recordLabel(tx, record);
  return record.preview?.text ? markdownPreviewText(record.preview.text) : tx('trajectory:layout.compacted');
}

/** The plain one-line text a record row shows, as Harness's display text. */
export function recordText(tx: Translate, record: TraceRecord): string {
  if (record.kind === 'compaction') return compactionText(tx, record);
  const preview = record.preview?.text ? markdownPreviewText(record.preview.text) : '';
  const attachments = attachmentSummary(tx, record);
  return attachments === '' ? preview : preview === '' ? attachments : `${attachments} · ${preview}`;
}

/** Trigger-mode chip: names how the runtime admitted this Compaction. */
export function CompactionModeTag({ record }: { record: TraceRecord }) {
  const tx = useTranslation();
  const label = compactionModeLabel(tx, record);
  if (label === undefined) return null;
  return <span className={trajectoryCss.compactionMode} data-compaction-mode={record.compaction?.mode}>{label}</span>;
}

/** Span Links from a proactive Compaction to the Turns that triggered and waited
 * on it. Resolvable Attempts render as buttons that navigate; unknown ids stay text. */
export function CompactionSpanLinks({ record, turnLabel, onFocusTurn }: {
  record: TraceRecord;
  turnLabel?: (attemptId: string) => string | undefined;
  onFocusTurn?: (attemptId: string) => void;
}) {
  const tx = useTranslation();
  const ownership = compactionOwnership(record);
  if (ownership.kind !== 'linked') return null;
  const links: { kind: 'triggering' | 'waiting'; id: string }[] = [];
  if (ownership.triggering) links.push({ kind: 'triggering', id: ownership.triggering });
  if (ownership.waiting) links.push({ kind: 'waiting', id: ownership.waiting });
  if (links.length === 0) return null;
  return <span className={trajectoryCss.compactionLinks}>
    {links.map(({ kind, id }) => {
      const prefix = tx(`trajectory:compaction.link.${kind}`);
      const label = turnLabel?.(id);
      if (label !== undefined && onFocusTurn) {
        return <button key={kind} type="button" className={trajectoryCss.compactionLink} data-compaction-link={kind}
          onClick={event => { event.stopPropagation(); onFocusTurn(id); }}
          onKeyDown={event => {
            if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); event.stopPropagation(); onFocusTurn(id); }
            else event.stopPropagation();
          }}>{prefix} {label}</button>;
      }
      return <span key={kind} className={trajectoryCss.compactionLinkStatic} data-compaction-link={kind}>{prefix} {label ?? <code>{id}</code>}</span>;
    })}
  </span>;
}

/** The text a row lists, as Harness's row label names it: a Tool's call, a record's display text. */
export function listText(tx: Translate, item: InspectableDisplayItem): string {
  const record = item.record;
  if (item.type === 'WorkflowNode') return [item.workflowNode.instance.node, item.workflowNode.input_preview, item.workflowNode.output_preview].filter(Boolean).join(' → ');
  if (item.type === 'SystemPromptCell') return item.label;
  if (item.type === 'ContextRow') return item.context.preview?.text ? markdownPreviewText(item.context.preview.text) : '';
  if (record.tool) return [record.tool.name ?? record.tool.tool_id, modelToolArgumentPreview(record.tool.arguments)].filter(Boolean).join(' ');
  const text = recordText(tx, record);
  return text === '' && record.kind === 'assistant' && record.calls.length ? tx('trajectory:record.tool-call-only') : text;
}

/** One row's content cell. */
export function CellContent({ item }: { item: InspectableDisplayItem }) {
  const tx = useTranslation();
  const record = item.record;
  if (item.type === 'WorkflowNode') {
    const node = item.workflowNode, path = [...node.instance.block.definition.blocks, ...node.instance.block.invocations.map(String), node.instance.node].join(' / ');
    const kind = node.kind ? tx(`common:workflow.kind.${node.kind}`) : cellLabel(tx, 'workflow_node');
    return <span className={trajectoryCss.resultPreview} title={path}>
      <span className={`${trajectoryCss.resultRequest} ${trajectoryCss.workflowNodeRequest}`}>
        <span className={trajectoryCss.workflowNodeKind} data-node-kind={node.kind ?? undefined} title={kind}>{kind}</span>
        <span className={trajectoryCss.workflowNodeInput}><span className={trajectoryCss.toolCallNameTypeface}>{node.instance.node}</span>
          {node.instance.block.invocations.length > 0 && <span className={trajectoryCss.workflowPath}>[{node.instance.block.invocations.join('/')}]</span>}
          <span className={trajectoryCss.toolCallPayload}>{node.input_preview ?? tx(node.input_omitted ? 'trajectory:workflow.body-omitted' : 'trajectory:workflow.input-not-recorded')}</span>
        </span>
      </span>
      <span className={trajectoryCss.inlineResult}><span className={trajectoryCss.arrow}>→</span><span className={trajectoryCss.inlineResultText}>{node.output_preview ?? (node.state.type === 'settled' ? tx(node.output_omitted ? 'trajectory:workflow.body-omitted' : 'trajectory:workflow.output-not-recorded') : workflowStatus(node.state, tx))}</span></span>
    </span>;
  }
  if (item.type === 'SystemPromptCell') {
    // As in Harness, the row names the change; the prompt itself is inspected.
    return <span className={trajectoryCss.contentText} title={item.label} data-system-prompt-state={record.request?.system_prompt.state} data-tool-catalog-state={record.request?.tool_catalog}>{item.label}</span>;
  }
  if (item.type === 'ContextRow') {
    const text = item.context.preview?.text ? markdownPreviewText(item.context.preview.text) : '';
    return <span className={trajectoryCss.contentText} title={text}>{text || '—'}</span>;
  }
  if (record.tool) {
    const name = record.tool.name ?? record.tool.tool_id;
    const args = modelToolArgumentPreview(record.tool.arguments);
    const preview = record.preview?.text;
    const imageRead = record.tool.tool_id === READ_IMAGE_TOOL && record.tool.outcome === 'success' && record.attachments.some(artifact => artifact.image);
    const result = (imageRead && (!preview || preview === READ_IMAGE_RECEIPT) ? attachmentSummary(tx, record) || preview : preview) ?? record.tool.detail?.text;
    const request = [name, args].filter(Boolean).join(' ');
    return <span className={result === undefined ? trajectoryCss.contentText : trajectoryCss.resultPreview} title={result === undefined ? request : `${request} → ${result}`}>
      <span className={result === undefined ? undefined : trajectoryCss.resultRequest}>
        <span className={trajectoryCss.toolCallNameTypeface}>{name}</span>
        {args !== undefined && <span className={trajectoryCss.toolCallPayload}>{args}</span>}
      </span>
      {result !== undefined && <span className={isErrorRecord(record) ? `${trajectoryCss.inlineResult} ${trajectoryCss.error}` : trajectoryCss.inlineResult}>
        <span className={trajectoryCss.arrow}>→</span>
        <span className={trajectoryCss.inlineResultText}>{result}</span>
      </span>}
    </span>;
  }
  const text = recordText(tx, record);
  if (text === '' && record.kind === 'assistant' && record.calls.length) {
    return <span className={trajectoryCss.contentText}><span className={trajectoryCss.toolCallOnly}>{tx('trajectory:record.tool-call-only')}</span></span>;
  }
  return <span className={trajectoryCss.contentText} title={text}>{text || '—'}</span>;
}
