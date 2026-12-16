import { modelToolCall } from '../../../../protocol/app-server/model-tool-call';
import { CODE_MODE_TOOL_ID, codeModeDomain } from '../../../../protocol/app-server/code-mode';
import { CodeModeChildren, useCodeModeRun } from '../agent/CodeModeChildren';
import { canonicalLocatorKey } from '../../../../protocol/app-server/content-identity';
import { isComposedTraceId, originalTraceId, traceInspectionHead, type TraceImmutableCache } from '../../client/trace';
import type { TraceReadErrorKind } from '../../client/trace-errors';
import { TraceErrorNotice } from './TraceErrorNotice';
import {traceRequestAccepts,sameTraceStep,traceOccurrenceKey,traceFieldKey} from '../../../../protocol/app-server/trace-identity';
import type { TraceDisplayBlock } from '../../client/trace-content';
import { completeTools } from '../../client/request-system';
import { useTraceContent, type ToolContent } from './useTraceContent';
import { OriginalViewer } from '../agent/OriginalViewer';
import { TraceFields } from './TraceFields';
import { RequestInput } from './RequestInput';
import { CompactionInspection } from './CompactionInspection';
import { Button } from '@/components/ui/button';
import { parseJson, isJsonNumber } from '../../presentation/primitives/json';
import type { Translate } from '../../locale/translation';
import { useTranslation } from '../../locale/react';
import { backgroundLaunch, bashOutput } from '../../bindings/jobs';
import { READ_IMAGE_RECEIPT, READ_TOOL, readImageName } from '../../bindings/tools';
import { traceStateLabel } from '../../bindings/status-labels';
import { ToolDetails } from '../../presentation/agent/ToolDetails';
import { recordedToolDetails } from '../../bindings/recorded-tool-details';
/* Copyright (c) 2026 DeepSeek. MIT. Adapted from pinned Harness ui-trajectory/TrajectoryTable.tsx inspector; see PROVENANCE.md. */
/**
 * The record inspector, ported from the Harness details panel.
 *
 * Tabs vary by record kind exactly as in Harness: a Summary of facts and
 * previews, then the full Preview/Raw, Payload/Result/Schema or
 * Options/Usage/Timing views. Values come from the native Trace record and
 * its fetched detail; where a fact is not recorded the panel says so with
 * Harness's own wording rather than inventing it.
 */
import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { structuredPatch } from 'diff';
import type { InFlightAssistantMessage, TraceArtifact, TraceContentBlock, TraceDetail, TraceJson, TraceLiveInspection, TraceRecord, TraceToolDefinition, WorkflowNodeInstance } from '../../../../protocol/app-server/v95';
import { writeClipboard } from '../../presentation/primitives/clipboard';
import { jsonLabels } from './json-labels';
import { JsonTree } from '../../presentation/primitives/JsonTree';
import { trajectoryStringWrappingStore, useTrajectoryStringWrapping } from './preferences';
import { IconCheckOutline16, IconChevronRightOutline14, IconCopyOutline16, IconWrapLinesOutline16 } from '../../presentation/primitives/icons';
import { MarkdownText } from '../../presentation/markdown/MarkdownText';
import { CodeBlock } from '../../presentation/markdown/CodeBlock';
import { Artifact } from '../components/Artifact';
import { cellKind, cellLabel, isErrorRecord, CompactionSpanLinks } from './TrajectoryCell';
import { isBetweenTurnsItem, isReadyCompaction, compactionModeLabel, compactionOwnership, recordLabel, type InspectableDisplayItem, type TrajectoryFacet } from './layout';
import { formatDurationMillis, formatDurationMs, formatStartedAt, instantMillis, wireCount } from './timeline';
import { trajectoryCss } from './trajectoryCss';;
import { useWorkflowNodeContent } from './useWorkflowNodeContent';
import { workflowStatus } from '../agent/workflow-state';
import { MessageVersionPager } from '../agent/UserMessageVersions';
import type { TrajectoryRowActions } from './TrajectoryRow';
import { traceUserVersion } from './message-version';

type RecordState = 'complete' | 'running' | 'error';

const TAB_LABEL = {
  'request-input': 'trajectory:input.title',
  overview: 'trajectory:tab.summary',
  rendered: 'trajectory:tab.preview',
  raw: 'trajectory:tab.raw',
  source: 'trajectory:tab.source',
  input: 'trajectory:tab.payload',
  output: 'trajectory:tab.result',
  schema: 'trajectory:tab.schema',
  timing: 'trajectory:tab.timing',
  options: 'trajectory:tab.options',
  usage: 'trajectory:tab.usage',
  'system-prompt': 'trajectory:tab.system-prompt',
  tools: 'trajectory:tab.tools',
  diff: 'trajectory:tab.diff',
} as const;

/** The Harness tab set for one selected item. */
export function inspectorTabs(item: InspectableDisplayItem): TrajectoryFacet[] {
  if (item.type === 'WorkflowNode') return item.workflowNode.definition
    ? ['overview', 'input', 'output', 'schema', 'timing'] : ['overview', 'input', 'output', 'timing'];
  if (item.type === 'SystemPromptCell') {
    if (item.record.kind === 'configuration') return ['system-prompt'];
    return item.record.request?.system_prompt.state === 'changed' || item.record.request?.tool_catalog === 'changed' ? ['diff', 'system-prompt', 'tools'] : ['system-prompt', 'tools'];
  }
  if (item.type === 'RequestBoundary') return ['overview', 'request-input', 'options', 'usage', 'timing'];
  if (item.type === 'ContextRow') return ['overview', 'rendered', 'raw', 'source'];
  switch (item.record.kind) {
    case 'user':
    case 'context': return ['overview', 'rendered', 'raw', 'source'];
    case 'assistant': return ['overview', 'rendered', 'raw'];
    case 'compaction': return ['overview', 'raw'];
    case 'tool': return ['overview', 'input', 'output', 'schema', 'timing'];
    default: return ['overview', 'rendered', 'timing'];
  }
}

function stateOf(record: TraceRecord): RecordState {
  if (isErrorRecord(record)) return 'error';
  return record.state === 'completed' ? 'complete' : record.state === 'running' || record.state === 'pending' || record.state === 'waiting' ? 'running' : 'complete';
}

function StatusValue({ state, nativeState }: { state: RecordState; nativeState?: TraceRecord['state'] }) {
  const tx = useTranslation();
  return <dd className={state === 'error' ? trajectoryCss.error : undefined}>
    {nativeState ? traceStateLabel(tx, nativeState) : tx(state === 'error' ? 'trajectory:status.failed' : state === 'running' ? 'trajectory:status.pending' : 'trajectory:status.completed')}
  </dd>;
}

/** Whether a click lands on an active text selection and should keep it. */
function clickSelectsText(target: Node): boolean {
  const selection = window.getSelection();
  return selection !== null && !selection.isCollapsed && selection.rangeCount > 0 && selection.getRangeAt(0).intersectsNode(target);
}

function StartedAtValue({ timestamp }: { timestamp: number | undefined }) {
  const tx = useTranslation();
  const [showUnix, setShowUnix] = useState(false);
  if (timestamp === undefined) return <dd>{tx('trajectory:timing.not-available')}</dd>;
  return <dd>
    <button type="button" className={trajectoryCss.timestampToggle} title={showUnix ? tx('trajectory:timing.show-local-time') : tx('trajectory:timing.show-unix-timestamp')}
      onClick={event => { if (!clickSelectsText(event.currentTarget)) setShowUnix(current => !current); }}>
      {showUnix ? (timestamp / 1_000).toFixed(3) : formatStartedAt(timestamp)}
    </button>
  </dd>;
}

function NoPayload({ children }: { children: ReactNode }) {
  return <p className={trajectoryCss.noPayload}>{children}</p>;
}

function DetailPending({ error, errorKind, deferred, offline, onRetry }: { error: string | undefined; errorKind?: TraceReadErrorKind; deferred?: boolean; offline?: boolean; onRetry?: () => void }) {
  const tx = useTranslation();
  if (error) {
    return <TraceErrorNotice error={error} errorKind={errorKind} onRetry={onRetry} />;
  }
  if (offline) {
    return <TraceErrorNotice error={undefined} errorKind="offline" onRetry={onRetry} />;
  }
  return <p role="status" className={trajectoryCss.noPayload}>{tx(deferred ? 'common:activity.loading' : 'trajectory:details.loading')}</p>;
}

/** Keep the selected visit available while its reader is pending or failed. */
export function WorkflowNodeReadInspector({ node, error, errorKind, onRetry, onClose }: { node: WorkflowNodeInstance; error?: string; errorKind?: TraceReadErrorKind; onRetry: () => void; onClose: () => void }) {
  const tx = useTranslation();
  return <>
    <div className={trajectoryCss.detailsHeader}>
      <div className={trajectoryCss.detailsTitle}>
        <span className={trajectoryCss.kindTag} data-role-kind="workflow_node">{cellLabel(tx, 'workflow_node')}</span>
        <span className={trajectoryCss.detailsLocation}>{node.node}</span>
      </div>
      <button type="button" className={trajectoryCss.close} aria-label={tx('trajectory:details.close')} onClick={onClose}><span aria-hidden="true">×</span></button>
    </div>
    {error ? <div className={trajectoryCss.detailBody}>
      <DetailPending error={error} errorKind={errorKind} onRetry={onRetry} />
    </div> : <div className={trajectoryCss.detailBody} role="status" aria-busy="true" aria-label={tx('trajectory:details.loading')} />}
  </>;
}

function jsonStringWrapping(tx: Translate) {
  return {
    getDefault: trajectoryStringWrappingStore.getSnapshot,
    setDefault: trajectoryStringWrappingStore.set,
    label: tx('trajectory:record.wrap-lines'),
  };
}

function Json({ value, label, preview = false, error = false }: { value: unknown; label: string; preview?: boolean; error?: boolean }) {
  const tx = useTranslation();
  const className = [preview ? trajectoryCss.jsonPreview : trajectoryCss.jsonPayload, error ? trajectoryCss.errorPayload : undefined].filter(Boolean).join(' ');
  if (value === null || typeof value !== 'object' || isJsonNumber(value)) return <pre className={[trajectoryCss.payload, preview ? trajectoryCss.payloadPreview : undefined, error ? trajectoryCss.errorPayload : undefined].filter(Boolean).join(' ')}>{JSON.stringify(value)}</pre>;
  return <JsonTree data={value} label={label} labels={jsonLabels(tx)} stringWrapping={jsonStringWrapping(tx)} collapsedStringLines={preview ? 3 : 12} className={className} />;
}

function parseJsonContainer(value: string): object | undefined {
  try {
    const parsed = parseJson(value);
    return typeof parsed === 'object' && parsed !== null ? parsed : undefined;
  } catch {
    return undefined;
  }
}

/** A Harness overview section: a titled preview that opens its full tab. */
function OverviewSection({ label, onOpen, actions, children }: { label: string; onOpen: () => void; actions?: ReactNode; children: ReactNode }) {
  const preview = useRef<HTMLDivElement>(null);
  const [hasMore, setHasMore] = useState(false);
  const measure = useCallback((element: HTMLElement) => {
    setHasMore(element.scrollHeight - element.clientHeight - element.scrollTop > 1);
  }, []);
  useLayoutEffect(() => {
    const element = preview.current!;
    measure(element);
    if (typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(() => measure(element));
    observer.observe(element);
    for (const child of element.children) observer.observe(child);
    return () => observer.disconnect();
  }, [children, measure]);
  return <section className={trajectoryCss.overviewSection}>
    <h3 className={trajectoryCss.overviewHeading}>
      <button type="button" className={trajectoryCss.overviewTitle} onClick={onOpen}>
        <span>{label}</span>
        <IconChevronRightOutline14 className={trajectoryCss.overviewTitleIcon} size={12} />
      </button>
      {actions}
    </h3>
    <div ref={preview} className={`${trajectoryCss.overviewPreview} ${trajectoryCss.summaryScrollRegion}`} data-summary-scroll-region="" data-scroll-more={hasMore || undefined}
      onScroll={event => measure(event.currentTarget)}>
      {children}
    </div>
  </section>;
}

function NavLink({ label, onClick }: { label: string; onClick: () => void }) {
  return <button type="button" className={trajectoryCss.overviewHierarchyNavLink} onClick={onClick}>
    <span>{label}</span>
    <IconChevronRightOutline14 className={trajectoryCss.overviewHierarchyJumpIconTight} size={11} />
  </button>;
}

/** Disjoint token buckets, as Harness reports a request. */
interface Usage { totalInput?: bigint; input?: bigint; cacheRead?: bigint; cacheWrite?: bigint; output?: bigint; reasoning?: bigint }

/** Native input tokens include the cached share; Harness shows both and the rest. */
function usageOf(record: TraceRecord | undefined): Usage | undefined {
  const usage = record?.request?.usage;
  if (!usage) return undefined;
  const cached = usage.details?.cached_input_tokens == null ? undefined : BigInt(usage.details.cached_input_tokens);
  const cacheWrite = usage.details?.cache_write_input_tokens == null ? undefined : BigInt(usage.details.cache_write_input_tokens);
  const classifiedInput = (cached ?? 0n) + (cacheWrite ?? 0n);
  const reasoning = usage.details?.reasoning_tokens == null ? undefined : BigInt(usage.details.reasoning_tokens);
  return {
    totalInput: usage.input_tokens == null ? undefined : BigInt(usage.input_tokens),
    input: usage.input_tokens == null || (cached === undefined && cacheWrite === undefined) || classifiedInput > BigInt(usage.input_tokens) ? undefined : BigInt(usage.input_tokens) - classifiedInput,
    cacheRead: cached,
    cacheWrite,
    output: usage.output_tokens == null ? undefined : BigInt(usage.output_tokens),
    ...(reasoning === undefined ? {} : { reasoning }),
  };
}

function UsageRows({ usage }: { usage: Usage | undefined }) {
  const tx = useTranslation();
  if (usage === undefined || Object.values(usage).every(value => value === undefined)) return <NoPayload>{tx('trajectory:usage.not-reported')}</NoPayload>;
  const tokens = (value: bigint) => tx('trajectory:unit.tokens', { value: String(value) });
  const totalInput = usage.totalInput;
  return <dl className={trajectoryCss.overview}>
    {totalInput !== undefined && <div><dt>{tx('trajectory:usage.input')}</dt><dd>{tokens(totalInput)}</dd></div>}
    {usage.cacheRead !== undefined && <div className={trajectoryCss.requestTokenDetail}><dt>{tx('trajectory:usage.cached')}</dt><dd>{tokens(usage.cacheRead)}</dd></div>}
    {usage.cacheWrite !== undefined && <div className={trajectoryCss.requestTokenDetail}><dt>{tx('trajectory:usage.cache-write')}</dt><dd>{tokens(usage.cacheWrite)}</dd></div>}
    {usage.input !== undefined && <div className={trajectoryCss.requestTokenDetail}><dt>{tx('trajectory:usage.other')}</dt><dd>{tokens(usage.input)}</dd></div>}
    {usage.output !== undefined && <div><dt>{tx('trajectory:usage.output')}</dt><dd>{tokens(usage.output)}</dd></div>}
    {usage.reasoning !== undefined && <div className={trajectoryCss.requestTokenDetail}><dt>{tx('trajectory:usage.reasoning')}</dt><dd>{tokens(usage.reasoning)}</dd></div>}
    {usage.output !== undefined && usage.reasoning !== undefined && <div className={trajectoryCss.requestTokenDetail}><dt>{tx('trajectory:usage.content')}</dt><dd>{tokens(usage.output - usage.reasoning)}</dd></div>}
  </dl>;
}

function TokenRows({ usage }: { usage: Usage | undefined }) {
  const tx = useTranslation();
  const tokens = (value: bigint) => tx('trajectory:unit.tokens', { value: String(value) });
  return <>
    <div><dt>{tx('trajectory:usage.tokens')}</dt><dd>{usage?.output === undefined ? '—' : tokens(usage.output)}</dd></div>
    {usage?.reasoning !== undefined && <div className={trajectoryCss.requestTokenDetail}><dt>{tx('trajectory:usage.reasoning')}</dt><dd>{tokens(usage.reasoning)}</dd></div>}
    {usage?.output !== undefined && usage.reasoning !== undefined && <div className={trajectoryCss.requestTokenDetail}><dt>{tx('trajectory:usage.content')}</dt><dd>{tokens(usage.output > usage.reasoning ? usage.output - usage.reasoning : 0n)}</dd></div>}
  </>;
}

/** Harness's assistant timing panel, from the request's native generation evidence. */
function RequestTiming({ request, firstOutput }: { request: TraceRecord; firstOutput?: TraceLiveInspection['first_output_ms'] }) {
  const tx = useTranslation();
  const generation = request.request?.generation;
  const total = wireCount(request.timing.duration_ms);
  const ttft = wireCount(generation?.ttft_ms ?? firstOutput);
  const decoding = wireCount(generation?.generation_ms);
  const rate = generation?.output_tokens_per_second ?? undefined;
  const running = stateOf(request) === 'running';
  return <dl className={trajectoryCss.overview}>
    <div><dt>{tx('trajectory:timing.started')}</dt><StartedAtValue timestamp={instantMillis(request.timing.started_at)} /></div>
    <div><dt>{tx('trajectory:timing.total-duration')}</dt><dd>{total !== undefined ? formatDurationMs(tx, total) : running ? tx('trajectory:status.pending') : tx('trajectory:timing.not-recorded')}</dd></div>
    <div><dt>{tx('trajectory:timing.ttft')}</dt><dd>{ttft !== undefined ? formatDurationMs(tx, ttft) : tx('trajectory:timing.first-token-unavailable')}</dd></div>
    <div><dt>{tx('trajectory:timing.generation')}</dt><dd>{decoding !== undefined ? formatDurationMs(tx, decoding) : running ? tx('trajectory:status.pending') : tx('trajectory:timing.first-token-unavailable')}</dd></div>
    <div><dt>{tx('trajectory:timing.throughput')}</dt><dd>{rate !== undefined ? tx('trajectory:unit.tokens-per-second', { value: rate.toFixed(1) })
      : !request.request?.usage ? tx('trajectory:timing.usage-unavailable') : running ? tx('trajectory:status.pending') : tx('trajectory:timing.first-token-unavailable')}</dd></div>
  </dl>;
}

function RecordTiming({ record, preview = false }: { record: TraceRecord; preview?: boolean }) {
  const tx = useTranslation();
  const duration = wireCount(record.timing.duration_ms);
  return <dl className={trajectoryCss.overview}>
    <div><dt>{tx('trajectory:timing.started')}</dt><StartedAtValue timestamp={instantMillis(record.timing.started_at)} /></div>
    <div><dt>{tx('trajectory:timing.duration')}</dt><dd>{formatDurationMillis(tx, duration)}</dd></div>
    {!preview && <div><dt>{tx('trajectory:timing.source')}</dt><dd>{duration === undefined ? tx('trajectory:timing.not-available') : tx('trajectory:timing.session-timestamps')}</dd></div>}
  </dl>;
}

/** The text a message's blocks contribute to Markdown, in native order. */
function blockText(blocks: readonly TraceContentBlock[], type: 'text' | 'reasoning'): string {
  return blocks.flatMap(block => block.type === type || (type === 'text' && block.type === 'refusal') ? [block.text.text] : []).filter(Boolean).join('\n\n');
}

function blockArtifacts(blocks: readonly TraceContentBlock[]): TraceArtifact[] {
  return blocks.flatMap(block => block.type === 'image' ? [{ ...block.artifact, name: block.alt ?? block.artifact.name }] : block.type === 'file' ? [block.artifact] : []);
}

function rawBlockContent(block: TraceContentBlock): string {
  switch (block.type) {
    case 'text': case 'reasoning': case 'refusal': return block.text.text;
    case 'json': return JSON.stringify(block.value.value, null, 2);
    case 'tool_call': return JSON.stringify(block.arguments.value);
    case 'tool_result': return block.blocks.map(rawBlockContent).join('\n');
    case 'image': return block.alt ?? block.artifact.name ?? block.artifact.artifact_id;
    case 'file': return block.artifact.name ?? block.artifact.artifact_id;
    case 'upload': return block.name;
  }
}

function MarkdownFragment({ text, preview, compact = false }: { text: string; preview: boolean; compact?: boolean }) {
  return <div className={preview ? trajectoryCss.markdownPreview : trajectoryCss.markdownPayload}>
    <MarkdownText text={text} variant={compact ? 'compact' : 'normal'} />
  </div>;
}

function Attachments({ artifacts, preview, imageName }: { artifacts: readonly TraceArtifact[]; preview: boolean; imageName?: string }) {
  const tx = useTranslation();
  if (!artifacts.length) return null;
  return <ul className={preview ? `${trajectoryCss.attachments} ${trajectoryCss.attachmentsPreview}` : trajectoryCss.attachments} aria-label={tx('trajectory:attachment.list')}>
    {artifacts.map(artifact => <li key={artifact.artifact_id} className={trajectoryCss.attachmentRow}>
      <Artifact id={artifact.artifact_id} name={artifact.name ?? (artifact.image ? imageName : undefined)} image={artifact.image}
        mimeType={artifact.mime_type ?? undefined} inlineImage={artifact.image && imageName ? preview ? 'compact' : 'full' : undefined} />
    </li>)}
  </ul>;
}

function ToolCalls({ blocks, preview, onOpenCall }: { blocks: readonly TraceContentBlock[]; preview: boolean; onOpenCall: ((call: Extract<TraceContentBlock, {type:'tool_call'}>) => void) | undefined }) {
  const tx = useTranslation();
  const calls = blocks.flatMap(block => block.type === 'tool_call' ? [block] : []);
  if (!calls.length) return null;
  return <ul className={preview ? `${trajectoryCss.assistantToolCalls} ${trajectoryCss.assistantToolCallsPreview}` : trajectoryCss.assistantToolCalls}>
    {calls.map(call => <li key={call.call_id}>
      <button type="button" className={trajectoryCss.assistantToolCallButton} title={tx('trajectory:block.open-summary-title')} disabled={!onOpenCall} onClick={() => onOpenCall?.(call)}>
        <svg className={trajectoryCss.assistantToolCallIcon} width="12" height="12" viewBox="0 0 24 24" fill="none" aria-hidden="true">
          <path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94z" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" />
        </svg>
        <span className={trajectoryCss.assistantToolCallText}>
          <span className={trajectoryCss.assistantToolCallName}>{call.name}</span>
          <span className={trajectoryCss.assistantToolCallArgs}>{JSON.stringify(call.arguments.value)}</span>
        </span>
      </button>
    </li>)}
  </ul>;
}

function SourceBlocks({ blocks, onOpenCall }: { blocks: readonly TraceContentBlock[]; onOpenCall: ((call: Extract<TraceContentBlock, {type:'tool_call'}>) => void) | undefined }) {
  const tx = useTranslation();
  return <div className={trajectoryCss.sourceBlocks}>
    {blocks.map((block, index) => {
      const label = <span className={trajectoryCss.sourceBlockLabel}>{tx('trajectory:block.label', { index: index + 1, type: block.type })}</span>;
      return <section className={trajectoryCss.sourceBlock} key={index}>
        {block.type === 'tool_call' && onOpenCall
          ? <button type="button" className={trajectoryCss.sourceBlockJumpTarget} aria-label={tx('trajectory:block.open-summary', { index: index + 1 })} title={tx('trajectory:block.open-summary-title')} onClick={() => onOpenCall(block)}>
            {label}<IconChevronRightOutline14 className={trajectoryCss.sourceBlockJumpIcon} size={12} />
          </button>
          : <div className={trajectoryCss.sourceBlockHeader}>{label}</div>}
        <pre className={trajectoryCss.sourceBlockContent}>{rawBlockContent(block)}</pre>
      </section>;
    })}
  </div>;
}

/** Harness Markdown record content: thinking quote, output, calls and attachments. */
function MessageContent({ blocks, fallback, artifacts, rendered, preview = false, thinkingExpanded, onThinkingExpanded, onOpenCall }: {
  blocks: readonly TraceContentBlock[] | undefined;
  fallback: string | undefined;
  artifacts: readonly TraceArtifact[];
  rendered: boolean;
  preview?: boolean;
  thinkingExpanded: boolean;
  onThinkingExpanded: (expanded: boolean) => void;
  onOpenCall: ((call: Extract<TraceContentBlock, {type:'tool_call'}>) => void) | undefined;
}) {
  const tx = useTranslation();
  if (!rendered && blocks?.length) return <SourceBlocks blocks={blocks} onOpenCall={onOpenCall} />;
  const output = blocks ? blockText(blocks, 'text') : fallback ?? '';
  const thinking = blocks ? blockText(blocks, 'reasoning') : '';
  const files = [...new Map([...artifacts, ...blockArtifacts(blocks ?? [])].map(artifact => [artifact.artifact_id, artifact])).values()];
  const calls = blocks?.some(block => block.type === 'tool_call') === true;
  if (!rendered) return <pre className={`${trajectoryCss.payload} ${preview ? trajectoryCss.payloadPreview : ''}`}>{output}</pre>;
  if (!output && !thinking && !files.length && !calls) return <NoPayload>{tx('trajectory:record.no-content')}</NoPayload>;
  return <div className={thinking ? `${trajectoryCss.assistantContent} ${trajectoryCss.assistantContentRendered}` : undefined}>
    {thinking && <div className={preview && !output ? `${trajectoryCss.thinkingQuote} ${trajectoryCss.thinkingQuoteOnlyPreview}` : trajectoryCss.thinkingQuote}>
      <button type="button" className={trajectoryCss.thinkingToggle} aria-expanded={thinkingExpanded} onClick={() => onThinkingExpanded(!thinkingExpanded)}>
        {tx('trajectory:record.thinking')}
        <IconChevronRightOutline14 className={trajectoryCss.thinkingChevron} size={12} />
      </button>
      {thinkingExpanded && <MarkdownFragment text={thinking} preview={preview} compact />}
    </div>}
    {output && <div className={trajectoryCss.assistantOutput}><MarkdownFragment text={output} preview={preview} /></div>}
    <ToolCalls blocks={blocks ?? []} preview={preview} onOpenCall={onOpenCall} />
    <Attachments artifacts={files} preview={preview} />
  </div>;
}

/** A Tool result's blocks, as Harness shows its output blocks. */
function ToolResult({ record, detail, preview = false }: { record: TraceRecord; detail: Pick<ToolContent, 'result' | 'arguments'> | TraceDetail['tool']; preview?: boolean }) {
  const tx = useTranslation();
  const result = detail?.result;
  if (!result) return <><NoPayload>{tx(stateOf(record) === 'running' ? 'trajectory:code.running' : 'trajectory:record.no-result')}</NoPayload><Attachments artifacts={record.attachments} preview={preview} /></>;
  const error = result.outcome !== 'success';
  const artifacts = [...new Map([...record.attachments, ...result.attachments, ...blockArtifacts(result.blocks)].map(artifact => [artifact.artifact_id, artifact])).values()];
  const imageRead = !error && record.tool?.tool_id === READ_TOOL && artifacts.some(artifact => artifact.image);
  const args = modelToolCall(detail?.arguments?.value)?.arguments;
  const path = args && typeof args === 'object' && 'path' in args && typeof args.path === 'string' ? args.path : undefined;
  const imageName = imageRead ? readImageName(path) ?? tx('tools:tool-card.read-image') : undefined;
  const blocks = imageRead ? result.blocks.filter(block => block.type !== 'text' || block.text.truncated || block.text.text !== READ_IMAGE_RECEIPT) : result.blocks;
  const block = result.blocks.length === 1 ? result.blocks[0] : undefined;
  const value = block?.type === 'json' ? block.value.value : undefined;
  const bash = record.tool?.tool_id === 'tool-bash';
  const launch = !error ? backgroundLaunch(value, record.tool?.name ?? '') : undefined;
  if (launch) return <div>
    <p>{tx(launch.promoted ? 'common:activity.background-promoted' : 'common:activity.background-started')}</p>
    <p>{tx('common:activity.job-title', { id: launch.jobId })}</p>
    <pre className={trajectoryCss.payload}>{launch.outputPath ?? launch.outputError}</pre>
    {(launch.truncated || block?.type === 'json' && block.value.truncated) && <p>{tx('common:activity.job-output-truncated')}</p>}
    {launch.output && <pre className={trajectoryCss.resultBlockText}>{launch.output}</pre>}
    <Attachments artifacts={artifacts} preview={preview}/>
  </div>;
  // The overview shares Chat's recorded details. Result keeps the original
  // content blocks in its existing JSON/text view, without a second disclosure.
  if (preview && !error) {
    const content = result.blocks.flatMap((block): NonNullable<Parameters<typeof recordedToolDetails>[1]> =>
      block.type === 'json' && !block.value.truncated ? [{ type: 'json', value: block.value.value }]
        : block.type === 'text' && !block.text.truncated ? [{ type: 'text', text: block.text.text }] : []);
    const model = content.length === result.blocks.length ? recordedToolDetails(record.tool?.tool_id, content, tx) : undefined;
    if (model) return <><ToolDetails model={model}/><Attachments artifacts={artifacts} preview/></>;
  }
  const text = result.blocks.length === 1 && result.blocks[0]!.type === 'text' ? result.blocks[0]!.text.text : undefined;
  const json = text === undefined ? undefined : parseJsonContainer(text);
  if (json !== undefined && !error) return <><Json value={json} label={tx('trajectory:record.result-json')} preview={preview} /><Attachments artifacts={artifacts} preview={preview} imageName={imageName} /></>;
  return <div className={[trajectoryCss.resultBlocks, preview ? trajectoryCss.resultBlocksPreview : undefined, error ? trajectoryCss.errorPayload : undefined].filter(Boolean).join(' ')}>
    {error && result.detail?.text && <pre className={trajectoryCss.resultBlockText}>{result.detail.text}</pre>}
    {blocks.map((block, index) => block.type === 'json' && bash && bashOutput(block.value.value) !== undefined
      ? <pre key={index} className={trajectoryCss.resultBlockText}>{bashOutput(block.value.value) || tx('trajectory:record.no-output')}</pre>
      : block.type === 'json'
      ? <Json key={index} value={block.value.value} label={tx('trajectory:record.result-json')} preview={preview} error={error} />
      : block.type === 'image' || block.type === 'file' ? null
        : rawBlockContent(block) !== '' ? <pre key={index} className={trajectoryCss.resultBlockText}>{rawBlockContent(block)}</pre> : null)}
    {!result.blocks.length && !(error && result.detail?.text) && <pre className={`${trajectoryCss.resultBlockText} ${trajectoryCss.noOutputText}`}>{tx('trajectory:record.no-output')}</pre>}
    <Attachments artifacts={artifacts} preview={preview} imageName={imageName} />
  </div>;
}

function ToolPayload({ value, preview = false }: { value: TraceJson | null | undefined; preview?: boolean }) {
  const tx = useTranslation();
  if (!value) return <NoPayload>{tx('trajectory:record.no-payload')}</NoPayload>;
  return <Json value={value.value} label={tx('trajectory:record.payload-json')} preview={preview} />;
}

function Schema({ definition, preview = false }: { definition: TraceToolDefinition | null | undefined; preview?: boolean }) {
  const tx = useTranslation();
  if (!definition) return <NoPayload>{tx('trajectory:record.schema-unavailable')}</NoPayload>;
  const parameters = definition.input_schema.value;
  return <div className={preview ? `${trajectoryCss.schema} ${trajectoryCss.schemaPreview}` : trajectoryCss.schema}>
    <header className={trajectoryCss.schemaIntro}>
      <h3 className={trajectoryCss.schemaName}>{definition.name}</h3>
      <p className={trajectoryCss.schemaDescription}>{definition.description.text}</p>
    </header>
    <section className={trajectoryCss.schemaParameters}>
      <h4 className={trajectoryCss.schemaParametersTitle}>{tx('trajectory:record.parameters')}</h4>
      {parameters !== null && typeof parameters === 'object'
        ? <JsonTree data={parameters} label={tx('trajectory:record.named-parameters-json', { name: definition.name })} labels={jsonLabels(tx)} stringWrapping={jsonStringWrapping(tx)} collapsedStringLines={preview ? 3 : 12} className={trajectoryCss.schemaTree} />
        : <pre className={`${trajectoryCss.payload} ${preview ? trajectoryCss.payloadPreview : ''}`}>{JSON.stringify(parameters)}</pre>}
    </section>
  </div>;
}

function CopyAction({ text, label }: { text: string; label: string }) {
  const tx = useTranslation();
  const [state, setState] = useState<'idle' | 'copied' | 'failed'>('idle');
  useEffect(() => {
    if (state === 'idle') return;
    const timer = setTimeout(() => setState('idle'), 1_500);
    return () => clearTimeout(timer);
  }, [state]);
  const title = state === 'idle' ? label : tx(state === 'copied' ? 'trajectory:copied' : 'trajectory:copy.copy-failed');
  return <button type="button" className={trajectoryCss.programAction} data-state={state} aria-label={title} title={title}
    onClick={() => { void writeClipboard(text).then(ok => setState(ok ? 'copied' : 'failed')); }}>
    {state === 'copied' ? <IconCheckOutline16 size={12} /> : <IconCopyOutline16 size={12} />}
  </button>;
}

/** Harness program input: native program source with wrap, raw-JSON and copy actions. */
function ProgramInput({ source, language, args, onOpen }: { source: string; language: string | undefined; args: TraceJson | null | undefined; onOpen?: () => void }) {
  const tx = useTranslation();
  const contents = useId();
  const [wrapped, setWrapped] = useTrajectoryStringWrapping();
  const [showJson, setShowJson] = useState(false);
  const actions = <span className={trajectoryCss.programActions}>
    {!showJson && language !== undefined && <span className={trajectoryCss.programLanguage}>{language}</span>}
    {!showJson && <button type="button" className={trajectoryCss.programAction} aria-label={tx('trajectory:record.wrap-lines')} title={tx('trajectory:record.wrap-lines')} aria-pressed={wrapped} aria-controls={contents} onClick={() => setWrapped(!wrapped)}>
      <IconWrapLinesOutline16 size={12} />
    </button>}
    {onOpen === undefined && args && <button type="button" className={trajectoryCss.programAction} aria-label={tx('trajectory:code.original-json')} title={tx('trajectory:code.original-json')} aria-pressed={showJson} aria-controls={contents} onClick={() => setShowJson(value => !value)}>
      <svg width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
        <path d="M6 2H5a2 2 0 0 0-2 2v2a2 2 0 0 1-2 2 2 2 0 0 1 2 2v2a2 2 0 0 0 2 2h1" /><path d="M10 2h1a2 2 0 0 1 2 2v2a2 2 0 0 0 2 2 2 2 0 0 0-2 2v2a2 2 0 0 1-2 2h-1" />
      </svg>
    </button>}
    <CopyAction text={showJson && args ? JSON.stringify(args.value) : source} label={tx(showJson ? 'trajectory:copy.copy-json' : 'trajectory:code.copy-source')} />
  </span>;
  const body = <div id={contents} className={trajectoryCss.programContent} data-wrap={wrapped}>
    {showJson && args
      ? <Json value={args.value} label={tx('trajectory:record.parameters-json')} />
      : <CodeBlock code={source} lang={language} lineNumbers className={trajectoryCss.programSource} copyLabel={tx('trajectory:code.copy-source')} copiedLabel={tx('trajectory:copied')} />}
  </div>;
  return onOpen === undefined
    ? <section className={trajectoryCss.programPanel}><header className={trajectoryCss.overviewHeading}><span>{tx('trajectory:code.source')}</span>{actions}</header>{body}</section>
    : <OverviewSection label={tx('trajectory:code.source')} onOpen={onOpen} actions={actions}>{body}</OverviewSection>;
}

function promptDiffLines(before: string, after: string) {
  const patch = structuredPatch('', '', before, after, undefined, undefined, { context: 3 });
  return patch.hunks.flatMap((hunk, index) => [
    ...(index === 0 ? [] : [{ kind: 'meta' as const, text: '' }]),
    { kind: 'meta' as const, text: `@@ -${hunk.oldStart},${hunk.oldLines} +${hunk.newStart},${hunk.newLines} @@` },
    ...hunk.lines.flatMap(line => line.startsWith('\\') ? []
      : [{ kind: line.startsWith('+') ? 'added' as const : line.startsWith('-') ? 'removed' as const : 'context' as const, text: line }]),
  ]);
}

const DIFF_LINE = { meta: trajectoryCss.promptDiffLinemeta, context: trajectoryCss.promptDiffLinecontext, added: trajectoryCss.promptDiffLineadded, removed: trajectoryCss.promptDiffLineremoved };

function PromptDiffSection({ title, before, after }: { title: string; before: string; after: string }) {
  const lines = promptDiffLines(before, after);
  return lines.length > 0 && <section className={trajectoryCss.promptDiffSection}>
    <h3 className={trajectoryCss.promptDiffTitle}>{title}</h3>
    <pre className={trajectoryCss.promptDiff}>{lines.map((line, index) => <span className={DIFF_LINE[line.kind]} key={index}>{line.text || ' '}{'\n'}</span>)}</pre>
  </section>;
}

/** Each changed dimension needs complete frozen values from the native predecessor. */
function SystemPromptDiff({ detail, promptChanged, toolsChanged, tools, previousTools }: {
  detail: Pick<NonNullable<TraceDetail['request']>, 'predecessor' | 'previous_system_prompt' | 'effective_system_prompt'>;
  promptChanged: boolean; toolsChanged: boolean; tools?: TraceToolDefinition[]; previousTools?: TraceToolDefinition[];
}) {
  const tx = useTranslation(), previous = detail.previous_system_prompt, current = detail.effective_system_prompt;
  if (detail.predecessor.availability === 'not_applicable') return <NoPayload>{tx('trajectory:trajectory-inspector.no-predecessor-initial-prompt')}</NoPayload>;
  return <div className={trajectoryCss.promptDiffSections}>
    {promptChanged && (!previous ? <NoPayload>{tx('trajectory:trajectory-inspector.previous-prompt-unavailable-a-complete-diff-cannot-be-produced')}</NoPayload>
      : previous.truncated || current.truncated ? <NoPayload>{tx('trajectory:trajectory-inspector.a-complete-diff-cannot-be-produced')} {[
        current.truncated ? tx('trajectory:trajectory-inspector.current-prompt-truncated') : undefined,
        previous.truncated ? tx('trajectory:trajectory-inspector.previous-prompt-truncated') : undefined,
      ].filter(Boolean).join('; ')}</NoPayload>
        : <PromptDiffSection title={tx('trajectory:record.system-prompt')} before={previous.text} after={current.text}/>)}
    {toolsChanged && (!tools || !previousTools || !completeTools(tools) || !completeTools(previousTools)
      ? <NoPayload>{tx('trajectory:copy.previous-tool-catalog-unavailable')}</NoPayload>
      : <PromptDiffSection title={tx('trajectory:tab.tools')} before={JSON.stringify(previousTools, null, 2)} after={JSON.stringify(tools, null, 2)}/>)}
  </div>;
}

function ToolCatalog({ tools }: { tools: readonly TraceToolDefinition[] }) {
  const tx = useTranslation();
  if (!tools.length) return <NoPayload>{tx('trajectory:record.tools-missing')}</NoPayload>;
  return <div className={trajectoryCss.toolCatalog}>
    {tools.map((tool, index) => <details className={trajectoryCss.toolCatalogItem} key={`${tool.tool_id}:${index}`}>
      <summary className={trajectoryCss.toolCatalogSummary}>
        <IconChevronRightOutline14 className={trajectoryCss.toolCatalogChevron} size={12} />
        <svg className={trajectoryCss.toolCatalogIcon} width="12" height="12" viewBox="0 0 24 24" fill="none" aria-hidden="true">
          <path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94z" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" />
        </svg>
        <span className={trajectoryCss.toolCatalogName}>{tool.name}</span>
        <span className={trajectoryCss.toolCatalogDescription}>{tool.description.text}</span>
      </summary>
      <div className={trajectoryCss.toolCatalogDefinition}>
        {tool.description.text !== '' && <p className={trajectoryCss.toolCatalogFullDescription}>{tool.description.text}</p>}
        {tool.input_schema.value !== null && typeof tool.input_schema.value === 'object'
          ? <JsonTree data={tool.input_schema.value} label={tx('trajectory:record.named-parameters-json', { name: tool.name })} labels={jsonLabels(tx)} stringWrapping={jsonStringWrapping(tx)} className={trajectoryCss.toolCatalogTree} />
          : <pre className={trajectoryCss.payload}>{JSON.stringify(tool.input_schema.value)}</pre>}
      </div>
    </details>)}
  </div>;
}

/** The native producer of a User or Context message, in Harness's source wording. */
function sourceLabel(tx: Translate, source: unknown): string {
  if (typeof source === 'string') return source === 'human' ? tx('trajectory:source.user') : `${source[0]?.toUpperCase() ?? ''}${source.slice(1)}`;
  if (source && typeof source === 'object' && 'type' in source) {
    const value = source as { type: string; contributor?: string };
    if (value.type === 'certified_extension' && value.contributor) return tx('trajectory:source.plugin-named', { plugin: value.contributor });
    return `${value.type[0]?.toUpperCase() ?? ''}${value.type.slice(1)}`;
  }
  return tx('trajectory:source.unknown');
}

function MessageSource({ source }: { source: unknown }) {
  const tx = useTranslation();
  if (source === undefined) return <NoPayload>{tx('trajectory:source.not-recorded')}</NoPayload>;
  return <Json value={typeof source === 'object' && source !== null ? source : { value: source }} label={tx('trajectory:source.message-json')} />;
}

/** Props for the Trajectory record inspector. */
export interface TrajectoryInspectorProps {
  partial?: InFlightAssistantMessage;
  firstOutput?: TraceLiveInspection['first_output_ms'];
  liveToolResult?: unknown;
  item: InspectableDisplayItem;
  facet: TrajectoryFacet;
  onFacet: (facet: TrajectoryFacet) => void;
  detail?: TraceDetail | undefined;
  inputCut?:import('../../../../protocol/app-server/v95').CheckpointReadCut;
  inputReader?:import('../../client/trace').TraceFieldReader;
  detailPage?:import('../../../../protocol/app-server/v95').CheckpointPage;
  detailReader?:import('../../client/trace').TraceFieldReader;
  messageHistory?: TrajectoryRowActions['messageHistory'];
  loading?: boolean | undefined;
  stale?: boolean;
  error?: string | undefined;
  errorKind?: TraceReadErrorKind | undefined;
  offline?: boolean | undefined;
  contentCache?: TraceImmutableCache | undefined;
  conversationId?: string | undefined;
  activationId?: string | null | undefined;
  /** Request the heavy detail of this record; the owner fences the reply. */
  onLoadDetail: (id: string) => void;
  /** Force-invalidate stale headers/cuts and reload this record's detail. */
  onRetryDetail?: (id: string) => void;
  onLoadEarlier?:()=>void;
  onClose: () => void;
  /** Turn and group labels of the selected record in the loaded ledger. */
  location?: { turn?: string | undefined; group?: string | undefined } | undefined;
  /** The loaded window, for the record's own request, message and calls. */
  records: readonly TraceRecord[];
  /** Assistant record id → its loaded matching Tool executions. */
  executions: ReadonlyMap<string, readonly TraceRecord[]>;
  requestNumbers: ReadonlyMap<string, number>;
  /** Every native record from the conversation start through this item's
   * owner is loaded, with no intervening history gap. */
  completeHistory: boolean;
  /** Open another loaded record's summary (or a named tab). */
  onOpen: (recordId: string, facet?: TrajectoryFacet) => void;
  onOpenWorkflowCanvas?: (trigger: HTMLElement | null) => void;
  /** Resolve a Turn attempt to its display label, for Compaction Span Links. */
  turnLabel?: (attemptId: string) => string | undefined;
  /** Navigate to a Turn from a Compaction Span Link. */
  onFocusTurn?: (attemptId: string) => void;
}

/**
 * Render the inspector for one selected item.
 * @param props - the selected item, its fetched detail and navigation.
 * @returns the details panel contents.
 */
export function TrajectoryInspector({ inputCut, inputReader, detailPage,detailReader,item, partial, firstOutput, liveToolResult, facet, onFacet, detail, loading,stale,error,errorKind,offline,contentCache,conversationId,activationId,onLoadDetail,onRetryDetail,onLoadEarlier, onClose, location, records, executions, requestNumbers, completeHistory, onOpen, onOpenWorkflowCanvas, messageHistory, turnLabel, onFocusTurn }: TrajectoryInspectorProps) {
  const tx = useTranslation();
  const inspection=detailPage?traceInspectionHead(detailPage,originalTraceId(item.record.id)):undefined;
  const messagesHead=inspection?.content.type==='messages'?inspection.content.page:undefined;
  const record = item.record;
  // The selected durable content head never replaces the outer live lifecycle.
  const sourceRecord=inspection?.record??record;
  const hasInputReader = facet === 'request-input' && inputCut != null && inputReader != null;
  const retryDetail = useCallback(() => { (onRetryDetail ?? onLoadDetail)(record.id); }, [onRetryDetail, onLoadDetail, record.id]);
  useEffect(() => {
    if (item.type !== 'WorkflowNode' && record.has_detail && (stale || !detail && !detailPage) && !loading && !error) onLoadDetail(record.id);
  }, [item.type, record.id, record.has_detail, detail, detailPage,loading, stale, error, onLoadDetail]);
  const tabs = inspectorTabs(item);
  if (item.type === 'RecordRow' && item.record.kind === 'tool' && liveToolResult != null) tabs.push('raw');
  const active = tabs.includes(facet) ? facet : tabs[0]!;
  const workflowNode = item.type === 'WorkflowNode' ? item.workflowNode : undefined;
  const nodeContent = useWorkflowNodeContent(item, active);
  const nodeBody = (field: 'input' | 'output', preview = false) => {
    if (!workflowNode) return null;
    if (!workflowNode[field]) return <NoPayload>{tx(workflowNode[`${field}_omitted`] ? 'trajectory:workflow.body-omitted' : field === 'input' ? 'trajectory:workflow.input-not-recorded' : 'trajectory:workflow.output-not-recorded')}</NoPayload>;
    if (nodeContent?.error) return <DetailPending error={nodeContent.error} errorKind={nodeContent.errorKind} offline={offline} onRetry={nodeContent.retry}/>;
    if (!nodeContent?.values) return <DetailPending error={undefined} offline={offline} onRetry={nodeContent.retry}/>;
    return <Json value={nodeContent.values[field]} label={tx(field === 'input' ? 'trajectory:tab.payload' : 'trajectory:tab.result')} preview={preview}/>;
  };
  const predecessor=record.request?.predecessor;
  const previous=!isComposedTraceId(record.id)&&predecessor?.availability==='available'?records.find(row=>row.request&&(predecessor.request_id!=null?row.request.request_id===predecessor.request_id:predecessor.request_id_source!=null&&row.request.request_id_source!=null&&traceFieldKey(predecessor.request_id_source)===traceFieldKey(row.request.request_id_source))):undefined;
  const previousSequence=previous&&!isComposedTraceId(previous.id)&&/^trace:(0|[1-9][0-9]*)$/.exec(previous.id)?.[1];
  const previousDomain=previousSequence?`trace.records.${previousSequence}.detail.request.effective_system_prompt`:undefined;
  const native = useTraceContent(detailPage, detailReader, inspection, item, active, previousDomain, contentCache, conversationId, activationId);
  const resolved = native?.content;
  // Grouped inputs use their own canonical positions inside the inspector.
  const adoptedVersions = messageHistory && item.type === 'RecordRow' && record.kind === 'user'
    && !traceUserVersion(record, messageHistory.versions)
    ? (resolved?.messages ?? messagesHead?.items ?? []).flatMap(message => {
      if (!message.ordinary_input) return [];
      const key = canonicalLocatorKey(message.locator);
      const family = messageHistory.versions.get(key);
      if (!family) return [];
      const label = message.preview?.text || message.attachments.find(file => file.name)?.name || tx('trajectory:request.no-content');
      return [<li key={key}><span className={trajectoryCss.contentText} title={label}>{label}</span><MessageVersionPager compact family={family}
        disabled={messageHistory.disabled} onSwitch={messageHistory.switchVersion}/></li>];
    }) : [];
  // An Assistant record's own request is the one that accepted its message.
  const ownRequest = record.kind === 'assistant' ? records.find(candidate => partial
    ? candidate.request?.request_id === partial.request_id
    : traceRequestAccepts(candidate, record)) : undefined;
  const assistantOf = (id: string) => [...executions].find(([, tools]) => tools.some(tool => tool.id === id))?.[0];
  const parentAssistant = record.kind === 'tool' ? assistantOf(record.id) : undefined;
  const requestAssistant = item.type === 'RequestBoundary' ? records.find(candidate => traceRequestAccepts(record,candidate)) : undefined;
  const openCall = (call: Extract<TraceContentBlock, {type:'tool_call'}>) => {
    const proposal = (call as TraceDisplayBlock).nativeOccurrence ?? record.calls.find(proposal => proposal.call_id != null && proposal.call_id === call.call_id)?.occurrence;
    if (!proposal) return;
    const occurrence=traceOccurrenceKey(proposal);
    const tool = records.find(candidate => candidate.kind === 'tool' && candidate.tool?.occurrence!=null && traceOccurrenceKey(candidate.tool.occurrence)===occurrence && sameTraceStep(candidate.location,record.location));
    if (tool) onOpen(tool.id);
  };
  const [thinkingExpanded, setThinkingExpanded] = useState(true);
  const messages = item.type === 'ContextRow'
    ? item.context_message_id!=null ? detail?.request?.messages.filter(message => message.message_id === item.context_message_id) : undefined
    : record.kind === 'compaction' ? undefined : detail?.messages;
  // A detail with no canonical message leaves the record's own preview as the content.
  const partialBlocks = partial?.blocks?.map((block): TraceContentBlock => block.type === 'tool_call'
    ? { type: block.type, call_id: block.call_id ?? String(block.block_index), tool_id: block.tool_id ?? '', name: block.name,
      arguments: { value: parseJsonContainer(block.arguments) ?? block.arguments, truncated: false } }
    : { type: block.type, text: { text: block.text, truncated: false } });
  const blocks = partialBlocks ?? (resolved?.blocks?.length ? resolved.blocks : undefined) ?? (messages?.length ? messages.flatMap(message => message.blocks) : undefined);
  const fallback = item.type === 'ContextRow' ? item.context.preview?.text : messagesHead?.items.map(message => message.preview?.text ?? '').filter(Boolean).join('\n\n') || record.preview?.text;
  const acceptedCompactionPreview = inspection?.content.type === 'compaction' ? inspection.content.checkpoint?.summary_preview
    ?? (record.compaction?.outcome === 'committed' ? record.preview : undefined) : undefined;
  const artifacts = [...(resolved?.attachments ?? []), ...(item.type === 'ContextRow' ? item.context.attachments : record.attachments)];
  const source = item.type === 'ContextRow' ? item.context.source : resolved?.source ?? messagesHead?.items[0]?.source ?? messages?.[0]?.source ?? undefined;
  const kind = cellKind(item);
  const isInput = kind === 'user' || kind === 'context';
  // Admitted input cells are complete facts, whatever their Request later did.
  const state = item.type === 'ContextRow' || item.type === 'SystemPromptCell' ? 'complete' : stateOf(record);
  const toolDetail = resolved?.tool ?? detail?.tool ?? undefined;
  const program = toolDetail?.source ?? undefined;
  const programOccurrence = record.tool?.tool_id === CODE_MODE_TOOL_ID ? record.tool.occurrence : undefined;
  const programDomain = programOccurrence && codeModeDomain(programOccurrence);
  const [programOpen, setProgramOpen] = useState(false);
  const programRun = useCodeModeRun({
    identity: JSON.stringify([detailReader?.scope, record.id]),
    revision: detailPage?.read_cut.revision,
    children: programOpen,
    cut: detailPage?.read_cut,
    domain: programDomain ?? undefined,
    reader: detailReader,
    onRetryDetail: retryDetail,
    read: programDomain && detailPage && detailReader
      ? { page: (offset, limit, owns) => detailReader.page(detailPage.read_cut, programDomain, offset, owns, limit),
        value: (...args) => detailReader.value(...args) } : undefined,
  });
  const usage = usageOf(item.type === 'RequestBoundary' ? record : ownRequest);
  const cumulative = (() => {
    if (!completeHistory) return undefined;
    const index = records.indexOf(record);
    return records.slice(0, index + 1).reduce<Usage | undefined>((sum, candidate) => {
      const next = usageOf(candidate);
      if (!candidate.request) return sum;
      if (!next) return {};
      if (!sum) return next;
      const add = (key: keyof Usage) => sum[key] === undefined || next[key] === undefined ? undefined : sum[key] + next[key];
      return { totalInput: add('totalInput'), input: add('input'), cacheRead: add('cacheRead'), cacheWrite: add('cacheWrite'), output: add('output'), reasoning: add('reasoning') };
    }, undefined);
  })();
  const requestDetail = detail?.request ?? undefined;
  const options = resolved?.request?.options ?? (requestDetail ? {
    model: requestDetail.model,
    protocol: requestDetail.protocol,
    ...(requestDetail.profile ? { profile: requestDetail.profile } : {}),
    maxTokens: requestDetail.max_output_tokens,
    contextWindowTokens: requestDetail.context_window_tokens,
    ...(requestDetail.provider_id == null ? {} : { provider: requestDetail.provider_id }),
    ...(requestDetail.max_retries == null ? {} : { maxRetries: requestDetail.max_retries }),
    ...(requestDetail.retry_delay_ms == null ? {} : { retryDelayMs: requestDetail.retry_delay_ms }),
    ...Object.fromEntries(requestDetail.options.map(option => [option.name, option.value.value])),
  } : undefined);
  const pending = record.has_detail && !detail && !resolved;
  const detailError = native?.error ?? error;
  const detailErrorKind = native?.error ? native.errorKind : errorKind;
  const toolResult = (preview = false) => pending
    ? <><DetailPending error={detailError} errorKind={detailErrorKind} offline={offline} onRetry={retryDetail} />
      {(record.tool?.tool_id !== READ_TOOL || !record.attachments.some(artifact => artifact.image) || detailError) && <Attachments artifacts={record.attachments} preview={preview} />}
    </>
    : <ToolResult record={record} detail={toolDetail} preview={preview} />;
  const schema = (preview = false) => inspection?.content.type === 'tool' && inspection.content.definition.type !== 'available'
    ? <NoPayload>{tx(inspection.content.definition.type === 'absent' ? 'trajectory:record.schema-absent' : 'trajectory:record.schema-unavailable')}</NoPayload>
    : pending ? <DetailPending error={detailError} errorKind={detailErrorKind} offline={offline} onRetry={retryDetail} /> : <Schema definition={toolDetail?.definition} preview={preview} />;
  const requestNumber = requestNumbers.get(record.id);
  const content = (rendered: boolean, preview = false) => pending && (!fallback || !!detailError) && !blocks
    ? <DetailPending error={detailError} errorKind={detailErrorKind} offline={offline} onRetry={retryDetail} />
    : <>{record.kind === 'compaction' && !blocks && record.preview?.truncated && <p>{tx('agent:context.summary-truncated')}</p>}<MessageContent blocks={blocks} fallback={fallback} artifacts={artifacts} rendered={rendered} preview={preview} thinkingExpanded={thinkingExpanded} onThinkingExpanded={setThinkingExpanded} onOpenCall={partial || record.kind === 'compaction' || item.type === 'ContextRow' || item.type === 'RequestBoundary' ? undefined : openCall} /></>;
  const tabLabel = (tab: TrajectoryFacet) => tab === 'input' && program ? tx('trajectory:code.source') : tab === 'raw' && record.kind === 'compaction' ? tx('trajectory:tab.raw-output') : tx(TAB_LABEL[tab]);
  const sectionLabel = isBetweenTurnsItem(item) ? tx('trajectory:section.between-turns') : location?.turn;
  const detailLocation = item.type === 'SystemPromptCell' ? item.label
    : [sectionLabel, record.kind === 'compaction' ? undefined : location?.group].filter(Boolean).join(' · ');
  const title = item.type === 'RequestBoundary'
    ? <>
      <span className={trajectoryCss.requestDetailsDot} aria-hidden="true" />
      <span className={trajectoryCss.requestDetailsName}>{tx('trajectory:request.label', { request: requestNumber ?? '—' })}</span>
      {sectionLabel && <span className={trajectoryCss.detailsLocation}>{sectionLabel}</span>}
    </>
    : <>
      <span className={trajectoryCss.kindTag} data-role-kind={kind}>{cellLabel(tx, kind)}</span>
      {workflowNode && <span className={trajectoryCss.detailsLocation}>{workflowNode.instance.node}</span>}
      {record.kind === 'tool' && (toolDetail?.name ?? sourceRecord.tool?.name) != null && <span className={trajectoryCss.detailsLocation} title={toolDetail?.name ?? sourceRecord.tool?.name ?? undefined}>{toolDetail?.name ?? sourceRecord.tool?.name}</span>}
      {detailLocation && <span className={trajectoryCss.detailsLocation}>{detailLocation}</span>}
    </>;
  const panelClass = active === 'overview' ? `${trajectoryCss.detailBody} ${trajectoryCss.detailBodySummary}` : program && active === 'input' ? `${trajectoryCss.detailBody} ${trajectoryCss.detailBodyProgram}` : trajectoryCss.detailBody;

  const overview = () => {
    if (record.kind === 'hook') {
      if (inspection?.content.type !== 'hook') return <DetailPending error={detailError} errorKind={detailErrorKind} offline={offline} onRetry={retryDetail} />;
      const { run, outcome, disposition } = inspection.content;
      return <><dl className={trajectoryCss.overview}>
        <div><dt>{tx('resources:hooks.id')}</dt><dd>{run.scoped_rule_id}</dd></div>
        <div><dt>{tx('resources:hooks.phase')}</dt><dd>{run.phase}</dd></div>
        {run.tool_call_id && <div><dt>{tx('trajectory:details.tool-calls')}</dt><dd>{run.tool_call_id}</dd></div>}
        <div><dt>{tx('trajectory:details.status')}</dt><dd>{disposition ?? record.state}</dd></div>
        {outcome && <div><dt>{tx('trajectory:details.result')}</dt><dd><Json value={outcome} label={tx('trajectory:details.result')} /></dd></div>}
      </dl>{inspection.record.fields.filter(field => field.field.startsWith('hook_') && field.field !== 'hook_outcome').map(field =>
        <section key={traceFieldKey(field)} className={trajectoryCss.overviewSections}>
          <h4>{tx(`trajectory:evidence.${field.field as 'hook_input' | 'hook_stdout' | 'hook_stderr' | 'hook_mcp_arguments' | 'hook_mcp_reply'}`)}</h4>
          <TraceFields fields={[field]} cut={detailPage?.read_cut} reader={detailReader} owned={() => !stale} onRetry={retryDetail}/>
        </section>)}</>;
    }
    if (item.type === 'RequestBoundary') {
      const failure = requestDetail?.failure?.message.text ?? record.request?.failure_kind ?? undefined;
      return <>
        <dl className={`${trajectoryCss.overview} ${trajectoryCss.summaryScrollRegion}`} data-summary-scroll-region="">
          <div><dt>{tx('trajectory:details.status')}</dt><StatusValue state={state} /></div>
          {record.request?.provider_id != null && <div><dt>{tx('trajectory:details.provider')}</dt><dd>{record.request.provider_id}</dd></div>}
          {record.request && <div><dt>{tx('trajectory:details.model')}</dt><dd>{record.request.model??tx('common:activity.loading')}</dd></div>}
          {record.request?.max_retries != null && <div><dt>{tx('trajectory:details.transient-retry-limit')}</dt><dd>{record.request.max_retries}</dd></div>}
          {record.request?.retry_delay_ms != null && <div><dt>{tx('trajectory:details.retry-delay')}</dt><dd>{formatDurationMillis(tx, wireCount(record.request.retry_delay_ms))}</dd></div>}
          <div><dt>{tx('trajectory:details.tool-calls')}</dt><dd>{records.filter(candidate => candidate.kind === 'tool' && sameTraceStep(candidate.location,record.location)).length}</dd></div>
          {failure && <div><dt>{tx('trajectory:details.error')}</dt><dd className={trajectoryCss.error}>{failure}</dd></div>}
          {requestAssistant && <div><dt>{tx('trajectory:details.result')}</dt><dd className={trajectoryCss.overviewParentLinks}><NavLink label={tx('trajectory:details.assistant-message')} onClick={() => onOpen(requestAssistant.id)} /></dd></div>}
        </dl>
        <div className={trajectoryCss.overviewSections}>
          <OverviewSection label={tx('trajectory:tab.options')} onOpen={() => onFacet('options')}>
            {options ? <Json value={options} label={tx('trajectory:options.json')} preview /> : pending ? <DetailPending error={detailError} errorKind={detailErrorKind} offline={offline} onRetry={retryDetail} /> : <NoPayload>{tx('trajectory:options.not-recorded')}</NoPayload>}
          </OverviewSection>
          <OverviewSection label={tx('trajectory:tab.usage')} onOpen={() => onFacet('usage')}><UsageRows usage={usage} /></OverviewSection>
          <OverviewSection label={tx('trajectory:tab.timing')} onOpen={() => onFacet('timing')}><RequestTiming request={record} firstOutput={firstOutput} /></OverviewSection>
        </div>
      </>;
    }
    if (record.kind === 'compaction') {
      const mode = compactionModeLabel(tx, record);
      const ownership = compactionOwnership(record);
      const calls = inspection?.content.type === 'compaction' ? inspection.content.page.total : undefined;
      const checkpoint = inspection?.content.type === 'compaction' ? inspection.content.checkpoint?.checkpoint_id : undefined;
      return <>
        <dl className={`${trajectoryCss.overview} ${trajectoryCss.summaryScrollRegion}`} data-summary-scroll-region="">
          {mode !== undefined && <div><dt>{tx('trajectory:compaction.trigger')}</dt><dd data-compaction-mode={record.compaction?.mode}>{mode}</dd></div>}
          <div><dt>{tx('trajectory:compaction.ownership')}</dt><dd>
            {ownership.kind === 'turn' ? (location?.turn ?? tx('trajectory:section.between-turns'))
              : ownership.kind === 'linked' ? <CompactionSpanLinks record={record} turnLabel={turnLabel} onFocusTurn={onFocusTurn} />
              : tx('trajectory:section.between-turns')}
          </dd></div>
          <div><dt>{tx('trajectory:details.status')}</dt>{record.compaction?.outcome != null || isReadyCompaction(record)
            ? <dd className={state === 'error' ? trajectoryCss.error : undefined}>{recordLabel(tx, record)}</dd>
            : <StatusValue state={state} nativeState={record.state} />}</div>
          <div><dt>{tx('trajectory:timing.duration')}</dt><dd>{formatDurationMillis(tx, wireCount(record.timing.duration_ms))}</dd></div>
          {calls !== undefined && <div><dt>{tx('trajectory:compaction.calls')}</dt><dd>{BigInt(calls).toLocaleString()}</dd></div>}
          {checkpoint !== undefined && <div><dt>{tx('trajectory:compaction.checkpoint')}</dt><dd><code>{checkpoint}</code></dd></div>}
        </dl>
        {inspection?.content.type === 'compaction' && detailPage && detailReader
          ? <CompactionInspection initial={inspection.content.page} checkpoint={inspection.content.checkpoint}
            cut={detailPage.read_cut} reader={detailReader} accepted={inspection.record.compaction?.status?.accepted_fragments} onRetryDetail={retryDetail}/>
          : record.compaction?.outcome === 'committed' && record.preview ? content(true) : <DetailPending error={detailError} errorKind={detailErrorKind} offline={offline} onRetry={retryDetail}/>}
      </>;
    }
    const markdown = record.kind !== 'tool';
    return <>
      <dl className={`${trajectoryCss.overview} ${trajectoryCss.summaryScrollRegion}`} data-summary-scroll-region="">
        {isInput && source !== undefined && <div>
          <dt>{tx('trajectory:details.source')}</dt>
          <dd className={trajectoryCss.overviewParentLinks}><NavLink label={sourceLabel(tx, source)} onClick={() => onFacet('source')} /></dd>
        </div>}
        {ownRequest && <div>
          <dt>{tx('trajectory:details.source')}</dt>
          <dd className={trajectoryCss.overviewParentLinks}><NavLink label={tx('trajectory:request.label', { request: requestNumbers.get(ownRequest.id) ?? '—' })} onClick={() => onOpen(ownRequest.id)} /></dd>
        </div>}
        {parentAssistant && <div>
          <dt>{tx('trajectory:details.hierarchy')}</dt>
          <dd className={trajectoryCss.overviewParentLinks}><NavLink label={tx('trajectory:details.assistant-message')} onClick={() => onOpen(parentAssistant)} /></dd>
        </div>}
        <div><dt>{tx('trajectory:details.status')}</dt><StatusValue state={state}/></div>
        {record.kind === 'assistant' && <TokenRows usage={usage} />}
        {isInput && <div><dt>{tx('trajectory:timing.duration')}</dt><dd>{formatDurationMillis(tx, wireCount(record.timing.duration_ms) ?? 0)}</dd></div>}
      </dl>
      <div className={trajectoryCss.overviewSections}>
        {markdown
          ? <OverviewSection label={tx('trajectory:tab.preview')} onOpen={() => onFacet('rendered')}>{content(true, true)}</OverviewSection>
          : record.kind === 'tool'
            ? <>
              {program
                ? <ProgramInput source={program.text.text} language={program.language ?? undefined} args={toolDetail?.arguments} onOpen={() => onFacet('input')} />
                : <OverviewSection label={tx('trajectory:tab.payload')} onOpen={() => onFacet('input')}>{pending ? <DetailPending error={detailError} errorKind={detailErrorKind} offline={offline} onRetry={retryDetail} /> : <ToolPayload value={toolDetail?.arguments} preview />}</OverviewSection>}
              {programDomain && <details open={programOpen} onToggle={event => setProgramOpen(event.currentTarget.open)}>
                <summary>{tx('tools:code-mode.title')}{programRun.value && ` · ${tx('tools:code-mode.count', { count: programRun.value.total })}`}</summary>
                {programOpen && <CodeModeChildren run={programRun}/>}
                {programRun.value?.control && <p role="alert">{tx('tools:code-mode.control-failed')} · {programRun.value.control}</p>}
              </details>}
              <OverviewSection label={tx('trajectory:tab.result')} onOpen={() => onFacet('output')}>{toolResult(true)}</OverviewSection>
              <OverviewSection label={tx('trajectory:tab.schema')} onOpen={() => onFacet('schema')}>{schema(true)}</OverviewSection>
            </>
            : null}
        {ownRequest && <OverviewSection label={tx('trajectory:timing.request')} onOpen={() => onOpen(ownRequest.id, 'timing')}><RequestTiming request={ownRequest} firstOutput={partial ? firstOutput : undefined} /></OverviewSection>}
        {!isInput && record.kind !== 'assistant' && <OverviewSection label={tx('trajectory:tab.timing')} onOpen={() => onFacet('timing')}><RecordTiming record={record} preview /></OverviewSection>}
      </div>
    </>;
  };

  const body = () => {
    if (workflowNode) {
      if (active === 'input') return nodeBody('input');
      if (active === 'output') return nodeBody('output');
      if (active === 'schema') return !nodeContent?.values
        ? <DetailPending error={nodeContent?.error} errorKind={nodeContent?.errorKind} offline={offline} onRetry={nodeContent?.retry}/>
        : <Schema definition={nodeContent.values.definition as TraceToolDefinition}/>;
      if (active === 'timing') return <RecordTiming record={{ ...record, timing: workflowNode.timing }}/>;
      return <><dl className={trajectoryCss.overview}>
        {workflowNode.kind && <div><dt>{tx('trajectory:workflow.node-kind')}</dt><dd>{tx(`common:workflow.kind.${workflowNode.kind}`)}</dd></div>}
        <div><dt>{tx('trajectory:workflow.node-state')}</dt><dd>{workflowStatus(workflowNode.state, tx)}</dd></div>
        <div><dt>{tx('trajectory:workflow.node-path')}</dt><dd>{[...workflowNode.instance.block.definition.blocks, ...workflowNode.instance.block.invocations.map(String), workflowNode.instance.node].join(' / ')}</dd></div>
      </dl><div className={trajectoryCss.overviewSections}>
        <OverviewSection label={tx('trajectory:tab.payload')} onOpen={() => onFacet('input')}>{nodeBody('input', true)}</OverviewSection>
        <OverviewSection label={tx('trajectory:tab.result')} onOpen={() => onFacet('output')}>{nodeBody('output', true)}</OverviewSection>
      </div></>;
    }
    switch (active) {
      case 'request-input': return <RequestInput record={record} cut={hasInputReader ? inputCut : detailPage?.read_cut} reader={hasInputReader ? inputReader : detailReader} inline={requestDetail} error={error} errorKind={errorKind} offline={offline} retry={retryDetail} />;
      case 'overview': return overview();
      case 'system-prompt': {
        const prompt = resolved?.request?.effective_system_prompt ?? requestDetail?.effective_system_prompt;
        if (!prompt) return <DetailPending error={detailError} errorKind={detailErrorKind} offline={offline} onRetry={retryDetail} />;
        return prompt.text === '' ? <NoPayload>{tx('trajectory:record.system-prompt-missing')}</NoPayload>
          : <div className={`${trajectoryCss.markdownPayload} ${trajectoryCss.systemPrompt}`}><MarkdownText text={prompt.text} /></div>;
      }
      case 'tools': {
        const tools = resolved?.request?.tools ?? requestDetail?.tools;
        return tools ? <ToolCatalog tools={tools} /> : <DetailPending error={detailError} errorKind={detailErrorKind} offline={offline} onRetry={retryDetail} />;
      }
      case 'diff': {
        if (!detailReader && !requestDetail && predecessor?.availability === 'available' && !previousDomain) return <p role="status" className={trajectoryCss.noPayload}>{tx('trajectory:field.previous-not-loaded')}{onLoadEarlier && <Button variant="ghost" onClick={onLoadEarlier}>{tx('trajectory:history.load-earlier')}</Button>}</p>;
        const current = resolved?.request?.effective_system_prompt ?? requestDetail?.effective_system_prompt;
        return current ? <SystemPromptDiff promptChanged={record.request?.system_prompt.state === 'changed'} toolsChanged={record.request?.tool_catalog === 'changed'} tools={resolved?.request?.tools ?? requestDetail?.tools} previousTools={resolved?.request?.previous_tools} detail={{ predecessor: requestDetail?.predecessor ?? record.request?.predecessor ?? { availability: 'not_applicable' }, effective_system_prompt: current, previous_system_prompt: resolved?.request?.previous_system_prompt ?? requestDetail?.previous_system_prompt }} />
          : <DetailPending error={detailError} errorKind={detailErrorKind} offline={offline} onRetry={retryDetail} />;
      }
      case 'rendered': return content(true);
      case 'raw': return liveToolResult != null ? <Json value={liveToolResult} label={tx('trajectory:tab.raw')} />
        : partial ? <Json value={partial.blocks} label={tx('trajectory:tab.raw')} /> : record.kind === 'compaction' && inspection?.content.type === 'compaction'
        ? acceptedCompactionPreview ? <>{acceptedCompactionPreview.truncated && <p>{tx('agent:context.summary-truncated')}</p>}<pre>{acceptedCompactionPreview.text}</pre></>
          : <Json value={inspection.content} label={tx('trajectory:tab.raw')}/>
        : content(false);
      case 'source': return <MessageSource source={source} />;
      case 'input':
        if (pending) return <DetailPending error={detailError} errorKind={detailErrorKind} offline={offline} onRetry={retryDetail} />;
        return program ? <ProgramInput source={program.text.text} language={program.language ?? undefined} args={toolDetail?.arguments} /> : <ToolPayload value={toolDetail?.arguments} />;
      case 'output': return toolResult();
      case 'schema': return schema();
      case 'options': return options ? <Json value={options} label={tx('trajectory:options.json')} /> : pending ? <DetailPending error={detailError} errorKind={detailErrorKind} offline={offline} onRetry={retryDetail} /> : <NoPayload>{tx('trajectory:options.not-recorded')}</NoPayload>;
      case 'usage': return <div className={trajectoryCss.usagePanel}>
        <section className={trajectoryCss.usageGroup}><h4 className={trajectoryCss.usageHeading}>{tx('trajectory:usage.this-request')}</h4><UsageRows usage={usage} /></section>
        <section className={trajectoryCss.usageGroup}><h4 className={trajectoryCss.usageHeading}>{tx('trajectory:usage.session-cumulative')}</h4><UsageRows usage={cumulative} /></section>
      </div>;
      case 'timing': return item.type === 'RequestBoundary' ? <RequestTiming request={record} firstOutput={firstOutput} /> : <RecordTiming record={record} />;
    }
  };

  return <>
    <div className={trajectoryCss.detailsHeader}>
      <div className={trajectoryCss.detailsTitle}>{title}</div>
      {onOpenWorkflowCanvas && <Button variant="ghost" size="sm" onClick={event => onOpenWorkflowCanvas(event.currentTarget)}>{tx('workflows:run-canvas.open')}</Button>}
      <button type="button" className={trajectoryCss.close} aria-label={tx('trajectory:details.close')} onClick={onClose}><span aria-hidden="true">×</span></button>
    </div>
    <div className={trajectoryCss.detailTabs} role="tablist" aria-label={tx('trajectory:details.event')}>
      {tabs.map(tab => <button key={tab} id={`trajectory-detail-${tab}`} type="button" role="tab" aria-controls="trajectory-detail-panel" aria-selected={active === tab}
        className={active === tab ? `${trajectoryCss.detailTab} ${trajectoryCss.detailTabActive}` : trajectoryCss.detailTab} onClick={() => onFacet(tab)}>
        {tabLabel(tab)}
      </button>)}
    </div>
    <div id="trajectory-detail-panel" className={panelClass} role="tabpanel" aria-labelledby={`trajectory-detail-${active}`}>
      {detailError && !pending && <DetailPending error={detailError} errorKind={detailErrorKind} offline={offline} onRetry={retryDetail}/>}
      {offline && !detailError && !pending && <p role="status" className={trajectoryCss.noPayload}>{tx('trajectory:state.offline-retained')}</p>}
      {adoptedVersions.length > 0 && <ul className={trajectoryCss.adoptedVersions}>{adoptedVersions}</ul>}
      {native?.view?.originals.map((source, index) => <OriginalViewer key={index} source={source} owned={() => !stale} onRetry={retryDetail}/>)}
      {native?.pages.map(({domain, offset, total, next}) => <div key={domain}>
        {offset > 0 && <Button variant="ghost" disabled={native.refreshing} onClick={() => native.navigate({domain, total, offset: 0})}>↤</Button>}
        {domain} · {offset} / {total}
        {next !== undefined && <Button variant="ghost" disabled={native.refreshing} onClick={() => native.navigate({domain, total, offset: next})}>{tx('trajectory:input.more')}</Button>}
      </div>)}
      {native?.original ? <OriginalViewer source={native.original} owned={() => !stale} onRetry={retryDetail}/> : body()}
    </div>
  </>;
}
