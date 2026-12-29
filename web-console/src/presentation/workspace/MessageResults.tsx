import type { ReactNode } from 'react';
import { useLocale, useTranslation } from '../../locale/react';
import { Checkbox } from '@/components/ui/checkbox';
import { Button } from '@/components/ui/button';
import { rowsCss } from './rowsCss';
import { workspaceBrowserCss as css } from './workspaceBrowserCss';
import clsx from 'clsx';

export interface MessageRow {
  key: string;
  message_id: string;
  role: 'user' | 'assistant' | 'tool';
  timestamp: number;
  workspace: string;
  title: string;
  snippet: string;
  highlights: readonly { start: number; end: number }[];
  open: () => void;
}

export interface MessageResultsProps {
  status: 'loading' | 'failed' | 'ready';
  hits: readonly MessageRow[];
  indexing: boolean;
  hasMore: boolean;
  tools: boolean;
  toggle: (value: boolean) => void;
  load?: () => void;
}

function excerpt({ snippet, highlights }: MessageRow) {
  const parts: ReactNode[] = [];
  let offset = 0;
  for (const { start, end } of highlights) {
    if (!(start >= offset && end > start && end <= snippet.length)) continue;
    parts.push(snippet.slice(offset, start), <mark className="bg-accent text-link font-semibold" key={start}>{snippet.slice(start, end)}</mark>);
    offset = end;
  }
  return [...parts, snippet.slice(offset)];
}

export function MessageResults({ messages, selected, activeId, select }: {
  messages: MessageResultsProps; selected?: string; activeId?: string; select: (key: string) => void;
}) {
  const tx = useTranslation();
  const locale = useLocale().active;
  const { hits, status, indexing, load } = messages;
  const feedback = status === 'loading' ? tx('workspace:search.loading')
    : status === 'failed' ? tx('workspace:search.failed')
    : indexing ? tx('workspace:search.indexing')
    : !hits.length ? tx('workspace:search.empty') : undefined;
  return <>
    <div className="mt-3 flex flex-wrap items-center justify-between gap-x-2">
      <h3 className={css.searchHeading}>{tx('workspace:search.messages')}</h3>
      <label className="flex min-h-8 cursor-pointer items-center gap-2 px-2 text-xs">
        <Checkbox checked={messages.tools} onCheckedChange={messages.toggle}/>{tx('workspace:search.tools')}
      </label>
    </div>
    {hits.map(hit => <button type="button" key={hit.key} id={selected === hit.key ? activeId : undefined} aria-current={selected === hit.key}
      className={clsx(rowsCss.searchResultRow, selected === hit.key && rowsCss.selected)}
      data-message-id={hit.message_id} onClick={() => { select(hit.key); hit.open(); }}>
      <span className="truncate text-sm font-medium">{hit.title}</span>
      <span className="flex gap-1 text-xs text-muted-foreground">
        <span>{tx(`workspace:search.${hit.role}`)}</span>
        <span className="min-w-0 flex-1 truncate" title={hit.workspace}>{hit.workspace}</span>
        <span>{new Date(hit.timestamp).toLocaleString(locale, { dateStyle: 'short', timeStyle: 'short' })}</span>
      </span>
      <span className="line-clamp-2 wrap-anywhere text-sm">{excerpt(hit)}</span>
    </button>)}
    {feedback && <p role="status" className={css.searchStatus}>{feedback}</p>}
    {load && <Button size="sm" variant="ghost" disabled={status === 'loading'} onClick={load}>
      {tx(status === 'failed' ? 'workspace:search.retry' : indexing && !messages.hasMore ? 'workspace:search.refresh' : 'workspace:search.more')}
    </Button>}
  </>;
}
