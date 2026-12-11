import { useEffect, useRef, useState } from 'react';
import { codeModeChild, CODE_MODE_PAGE_SIZE } from '../../../../protocol/app-server/code-mode';
import type { CodeModeChild, CheckpointPage } from '../../../../protocol/app-server/v88';
import { useTranslation } from '../../locale/react';
import { ToolCard, type ToolCardView } from '../../presentation/agent/ToolCard';
import { CatalogIcon } from '../../presentation/catalog/CatalogIcon';
import { McpIcon } from '../resources/mcp/McpIcon';

type ReadPage = (offset: number, limit: number, owns: () => boolean) => Promise<CheckpointPage>;

export function useCodeModeRun({ identity, revision, read, children = false }: {
  identity: string;
  revision: string | undefined;
  read: ReadPage | undefined;
  children?: boolean;
}) {
  const [limit, setLimit] = useState(CODE_MODE_PAGE_SIZE);
  const [current, setCurrent] = useState<{ identity: string; total: number; rows: CodeModeChild[]; control?: string; error?: string }>();
  const reader = useRef(read);
  reader.current = read;
  useEffect(() => {
    if (!reader.current || revision === undefined) return;
    const load = reader.current;
    let active = true;
    const owns = () => active;
    void (async () => {
      const header = await load(0, 1, owns);
      const total = Math.max(0, Number(header.total) - 1);
      const reason = header.items[0]?.value;
      const rows = new Map<number, CodeModeChild>();
      let offset = 1;
      while (active && children && offset <= total && rows.size < limit) {
        const page = await load(offset, Math.min(CODE_MODE_PAGE_SIZE, limit - rows.size), owns);
        if (page.total !== header.total || page.domain !== header.domain || page.cursor !== header.cursor) {
          throw new Error('Code Mode observation cut changed.');
        }
        for (const item of page.items) {
          const child = codeModeChild(item);
          rows.set(child.sequence, child);
        }
        const next = page.next_offset == null ? undefined : Number(page.next_offset);
        if (next === undefined) break;
        if (!Number.isSafeInteger(next) || next <= offset) throw new Error('Invalid Code Mode continuation.');
        offset = next;
      }
      if (active) setCurrent({ identity, total, rows: [...rows.values()].sort((a, b) => a.sequence - b.sequence).slice(0, limit), control: typeof reason === 'string' ? reason : undefined });
    })().catch(error => {
      if (active) setCurrent(previous => ({ identity, total: previous?.identity === identity ? previous.total : 0,
        rows: previous?.identity === identity ? previous.rows : [], control: previous?.identity === identity ? previous.control : undefined,
        error: String(error) }));
    });
    return () => { active = false; };
  }, [identity, revision, children, limit]);
  return { value: current?.identity === identity ? current : undefined, more: () => setLimit(count => count + CODE_MODE_PAGE_SIZE) };
}

export function CodeModeChildren({ run }: { run: ReturnType<typeof useCodeModeRun> }) {
  const tx = useTranslation();
  if (!run.value) return <p role="status">{tx('common:activity.loading')}</p>;
  const { total, rows, error } = run.value;
  return <>
    {error && <p role="alert">{error}</p>}
    {rows.length > 0 && <ol aria-label={tx('tools:code-mode.children')} className="flex list-none flex-col gap-1 border-l border-border pl-2">
      {rows.map(child => <li key={child.sequence} data-code-mode-child={child.sequence}><CodeModeChildCard child={child}/></li>)}
    </ol>}
    {!error && rows.length < total && <button type="button" className="text-sm underline" onClick={run.more}>{tx('tools:code-mode.show-more', { count: Math.min(total - rows.length, CODE_MODE_PAGE_SIZE) })}</button>}
  </>;
}

function CodeModeChildCard({ child }: { child: CodeModeChild }) {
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
        case 'cancelled': state = 'cancelled'; status = tx('common:state.cancelled'); break;
        case 'outcome_unknown': state = 'uncertain'; status = tx('common:state.uncertain'); detail = terminal.detail; break;
        case 'denied': state = 'failure'; status = tx('tools:code-mode.denied'); detail = terminal.reason; break;
        case 'timed_out': state = 'failure'; status = tx('tools:code-mode.timed-out'); break;
        case 'failed': state = 'failure'; status = tx('common:state.failure'); detail = terminal.error; break;
      }
      break;
    }
  }
  const display = child.display;
  const icon = <CatalogIcon icons={display?.tool_icons} size={14}
    fallback={<CatalogIcon icons={display?.source_icons} size={14} fallback={<McpIcon size={14}/>}/>}/>;
  return <ToolCard tool={{ variant: 'generic', state, nativeName: child.name, title: display?.source ? `${display.source} / ${child.name}` : child.name, icon,
    summary: [status, child.duration_ms == null ? undefined : tx('tools:code-mode.duration', { duration: child.duration_ms })].filter(Boolean).join(' · ') }}
    body={<>{detail && <p className="whitespace-pre-wrap break-words">{detail}</p>}<p>{tx('tools:code-mode.details-unavailable')}</p></>}/>;
}
