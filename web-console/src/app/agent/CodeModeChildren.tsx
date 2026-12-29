import { Terminal } from 'lucide-react';
import { PeerId } from './PeerSession';
import { peerResult } from '../../../../protocol/app-server/peer';
import { useState } from 'react';
import { codeModeChild, CODE_MODE_PAGE_SIZE } from '../../../../protocol/app-server/code-mode';
import { checkpointReadCutKey } from '../../../../protocol/app-server/content-identity';
import { readTraceValue, runWithCutRecovery } from '../../client/trace-content';
import { parseJson } from '../../../../protocol/app-server/json';
import { traceReaderIdentity, type TraceFieldReader } from '../../client/trace';
import { classifyTraceError, isReplacedScopeError, rawTraceErrorDetail, type TraceReadErrorKind } from '../../client/trace-errors';
import type { CardTool } from '../../bindings/tools';
import { Button } from '../../components/ui/button';
import { blockCss } from '../../presentation/agent/blockCss';
import { CodeModeStatus } from './CodeModeStatus';
import { ToolPresentation } from './ToolPresentation';
import type { CodeModeChild, CodeModeObservation, RuntimeClientToolOccurrence, CheckpointPage, CheckpointReadCut } from '../../../../protocol/app-server/v108';
import { useTranslation } from '../../locale/react';
import { ToolCard, type ToolCardView } from '../../presentation/agent/ToolCard';
import { CatalogIcon } from '../../presentation/catalog/CatalogIcon';
import { McpIcon } from '../resources/mcp/McpIcon';
import { TraceErrorNotice } from '../trajectory/TraceErrorNotice';
import { useCodeModeRead } from './useCodeModeRead';

type ReadPage = (offset: number, limit: number, owns: () => boolean) => Promise<CheckpointPage>;

type CodeModeValue = {
  total: number;
  rows: CodeModeChild[];
  control?: string;
  error?: string;
  errorKind?: TraceReadErrorKind;
};

export function useCodeModeRun({ identity, revision, read, cut, domain, reader, inline, children = false, onRetryDetail }: {
  identity: string;
  revision: string | undefined;
  read: { page: ReadPage; value: TraceFieldReader['value'] } | undefined;
  cut?: CheckpointReadCut;
  domain?: string;
  reader?: TraceFieldReader;
  inline?: CodeModeObservation | null;
  children?: boolean;
  onRetryDetail?: () => void;
}) {
  const [limit, setLimit] = useState(CODE_MODE_PAGE_SIZE);
  const [retryCount, setRetryCount] = useState(0);
  const versionKey = cut ? checkpointReadCutKey(cut) : revision;
  const requestKey = read && versionKey !== undefined
    ? JSON.stringify([versionKey, reader ? traceReaderIdentity(reader) : null, children, limit, retryCount])
    : undefined;
  const value = useCodeModeRead<CodeModeValue>(identity, requestKey, async (owns, previous) => {
    if (!read) return;
    const readWith = async (pageFn: ReadPage, valueReader: Pick<TraceFieldReader, 'value'>): Promise<CodeModeValue> => {
      const header = await pageFn(0, 1, owns);
      const total = Math.max(0, Number(header.total) - 1);
      const reason = header.items[0]?.value;
      const rows = new Map<number, CodeModeChild>();
      let offset = 1;
      while (owns() && children && offset <= total && rows.size < limit) {
        const page = await pageFn(offset, Math.min(CODE_MODE_PAGE_SIZE, limit - rows.size), owns);
        if (page.total !== header.total || page.domain !== header.domain || page.cursor !== header.cursor) {
          throw new Error('Code Mode observation cut changed.');
        }
        for (const item of page.items) {
          const original = item.deferred ? await readTraceValue(valueReader, page.read_cut,
            { domain: page.domain, item_offset: Number(item.offset), path: [] }, owns) : undefined;
          const child = codeModeChild(original ? { ...item, deferred: false, value: parseJson(original.text) } : item);
          if (rows.has(child.sequence)) throw Error('Duplicate Code Mode child.');
          rows.set(child.sequence, child);
        }
        const next = page.next_offset == null ? undefined : Number(page.next_offset);
        if (next === undefined) break;
        if (!Number.isSafeInteger(next) || next <= offset) throw new Error('Invalid Code Mode continuation.');
        offset = next;
      }
      return { total, rows: [...rows.values()].sort((a, b) => a.sequence - b.sequence).slice(0, limit), control: typeof reason === 'string' ? reason : undefined };
    };
    try {
      if (cut && domain && reader) {
        const { result } = await runWithCutRecovery(
          { cut, reader },
          owns,
          ({ cut: activeCut, reader: activeReader }) => readWith(
            (offset, pageLimit, current) => activeReader.page(activeCut, domain, offset, current, pageLimit),
            activeReader,
          ),
        );
        return result;
      }
      return await readWith(read.page, read);
    } catch (error) {
      if (isReplacedScopeError(error)) return previous;
      return {
        total: previous?.total ?? inline?.total ?? 0,
        rows: previous?.rows ?? inline?.children.slice(0, limit) ?? [],
        control: previous?.control,
        error: rawTraceErrorDetail(error),
        errorKind: classifyTraceError(error),
      };
    }
  });
  const initial = inline ? {
    total: inline.total,
    rows: [...inline.children].sort((a, b) => a.sequence - b.sequence).slice(0, limit),
    control: inline.control_failure ?? undefined,
    error: undefined,
    errorKind: undefined,
  } : undefined;
  const retry = () => {
    const kind = value?.errorKind;
    if (kind === 'read_cut_expired' || kind === 'offline' || kind === 'stale_scope') {
      onRetryDetail?.();
    }
    setRetryCount(count => count + 1);
  };
  return { identity, value: value ?? initial, more: () => setLimit(count => count + CODE_MODE_PAGE_SIZE), retry };
}

export function CodeModeChildren({ run, parent, messageId }: {
  run: ReturnType<typeof useCodeModeRun>; parent?: RuntimeClientToolOccurrence; messageId?: string | null;
}) {
  const message = messageId ?? (parent?.locator.type === 'by_message_id' ? parent.locator.message_id : run.identity);
  const tx = useTranslation();
  if (!run.value) return <p role="status">{tx('common:activity.loading')}</p>;
  const { total, rows, error, errorKind } = run.value;
  return <>
    {error && <TraceErrorNotice error={error} errorKind={errorKind} onRetry={run.retry} />}
    {rows.length > 0 && <ol aria-label={tx('tools:code-mode.children')} className={`flex list-none flex-col gap-1 ${parent ? 'm-0 p-0' : blockCss.inset}`}>
      {rows.map(child => <li key={child.sequence} data-code-mode-child={child.sequence}><CodeModeChildCard parent={parent} child={child} panelId={JSON.stringify([message, parent?.block_index, child.sequence])}/></li>)}
    </ol>}
    {!error && rows.length < total && <Button size="xs" variant="ghost" className="self-start ml-(--message-inset)" onClick={run.more}>{tx('tools:code-mode.show-more', { count: Math.min(total - rows.length, CODE_MODE_PAGE_SIZE) })}</Button>}
  </>;
}

function CodeModeChildCard({ child, parent, panelId }: { parent?: RuntimeClientToolOccurrence; child: CodeModeChild; panelId: string }) {
  const tx = useTranslation();
  let state: ToolCardView['state'];
  let status: string;
  let detail: string | undefined;
  switch (child.state.type) {
    case 'prepared': state = 'assembled'; status = tx('common:state.assembled'); break;
    case 'running': state = 'running'; status = tx('common:state.running'); break;
    case 'control_failed': state = 'failure'; status = tx('tools:code-mode.control-failed'); detail = child.state.reason; break;
    case 'settled': {
      const terminal = child.state.status;
      switch (terminal.type) {
        case 'success': state = 'success'; status = tx('common:state.success'); break;
        case 'cancelled': state = 'cancelled'; status = tx('common:state.cancelled'); detail = terminal.reason; break;
        case 'outcome_unknown': state = 'uncertain'; status = tx('common:state.uncertain'); detail = terminal.detail; break;
        case 'denied': state = 'failure'; status = tx('tools:code-mode.denied'); detail = terminal.reason; break;
        case 'timed_out': state = 'failure'; status = tx('tools:code-mode.timed-out'); break;
        case 'failed': state = 'failure'; status = tx('common:state.failure'); detail = terminal.error; break;
      }
      break;
    }
  }
  const display = parent && child.display?.source === 'builtin' ? undefined : child.display;
  const command = parent && child.tool_id === 'tool-bash';
  const icon = command ? <Terminal size={14} strokeWidth={1.6} aria-hidden/> : display && <CatalogIcon icons={display?.tool_icons} size={14}
    fallback={<CatalogIcon icons={display?.source_icons} size={14} fallback={<McpIcon size={14}/>}/>}/>;
  const title = display?.source ? display.source + ' / ' + child.name
    : command ? tx('tools:code-mode.commands') : child.name;
  let lifecycle: CardTool['state'] | undefined;
  if (child.arguments != null) {
    if (child.state.type === 'settled' && child.result) lifecycle = { type: 'settled', arguments: child.arguments, result: child.result };
    else if (child.state.type === 'prepared' || child.state.type === 'running') lifecycle = { type: child.state.type === 'prepared' ? 'assembled' : 'running', arguments: child.arguments };
  }
  return <div className="flex min-w-0 items-start gap-2 max-[560px]:flex-col max-[560px]:gap-0">
    <div className="min-w-0 flex-1 max-[560px]:w-full">
      {lifecycle ? <ToolPresentation occurrence={parent} childSequence={child.sequence} tool={{ name: child.name, tool_id: child.tool_id, state: lifecycle }}
        panelId={panelId} sourceName={display?.source} titleOverride={title} icon={icon}/>
        : <ToolCard tool={{ variant: 'generic', state, nativeName: child.name, title, icon, input: child.arguments ?? undefined,
          output: detail ?? tx('tools:code-mode.details-unavailable'), summary: '' }}/>}
      <PeerResult child={child}/>
    </div>
    <span className={parent && (state === 'success' || state === 'running' || state === 'assembled') ? 'sr-only' : 'shrink-0'}>
      <CodeModeStatus state={state} label={status} duration={child.duration_ms ?? child.result?.duration_ms}/>
    </span>
  </div>;
}

function PeerResult({ child }: { child: CodeModeChild }) {
  const tx = useTranslation();
  const result = peerResult(child);
  if (!result) return null;
  return <div className={`${blockCss.detail} max-h-60 overflow-auto wrap-anywhere`}>
    {result.type === 'send' && <p>{tx(result.as === 'message' ? 'inbound:sent' : 'inbound:response')} · {tx(`inbound:${result.delivery}`)} · <PeerId value={result.session_id}/> · <code>{result.message_id}</code></p>}
    {result.type === 'list' && result.sessions.map(row => <p key={row.session_id}><bdi>{row.name}</bdi> · {tx(row.may === 'start' ? 'inbound:start' : 'inbound:returnOnly')} · <PeerId value={row.session_id}/></p>)}
    {result.type === 'answer' && <>
      <p>{tx(`inbound:${result.state}`)}{!result.answers.length && ' · ' + tx('inbound:empty')}</p>
      {result.answers.map(({ author, at, text, truncated }, index) => <div key={at + ':' + index}>
        <div className="text-muted-foreground"><time dateTime={new Date(at).toISOString()}>{new Date(at).toLocaleString(tx.language)}</time>
          {' · '}{tx('inbound:preceding', { author: author?.kind === 'session' ? author.session_id ?? tx('inbound:peer') : tx(`inbound:${author?.kind ?? 'unknown'}`) })}
          {truncated && ' · ' + tx('inbound:truncated')}</div>
        <p className="whitespace-pre-wrap">{text}</p>
      </div>)}
    </>}
  </div>;
}
