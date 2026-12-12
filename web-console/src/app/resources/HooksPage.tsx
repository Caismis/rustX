import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { AlertCircleIcon, RefreshCwIcon, WebhookIcon } from 'lucide-react';
import type { CatalogRule } from '../../../../protocol/app-server/v90';
import type { AppServerClient } from '../../client/app-server';
import { RpcFailure } from '../../client/errors';
import { useTranslation } from '../../locale/react';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Empty, EmptyDescription, EmptyMedia, EmptyTitle } from '@/components/ui/empty';
import { Frame, FramePanel } from '@/components/ui/frame';
import { SegmentedControl, SegmentedControlItem } from '@/components/ui/segmented-control';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@/components/ui/table';
import { CatalogSearch } from '../../presentation/catalog/CatalogControls';
import { catalogCss } from '../../presentation/catalog/catalogCss';
import { CatalogListSkeleton } from '../../presentation/primitives/Skeleton';

interface Props {
  client: AppServerClient;
  session?: { id: string; cwd: string };
}
type Read = { owner: string; rules: CatalogRule[] } | { owner: string; failed: true; diagnostic?: string };
type StatusFilter = 'all' | 'active' | 'disabled';

export function HooksPage({ client, session }: Props) {
  const tx = useTranslation();
  const transport = useSyncExternalStore(client.subscribe, client.getSnapshot);
  const [scope, setScope] = useState<'user' | 'workspace'>(session ? 'workspace' : 'user');
  const [query, setQuery] = useState('');
  const [statusFilter, setStatusFilter] = useState<StatusFilter>('all');
  const [refresh, setRefresh] = useState(0);
  const [read, setRead] = useState<Read>();
  const sessionId = session?.id;
  const directory = session?.cwd;
  const available = transport.connection === 'connected' && (scope === 'user' || !!sessionId && !!directory);
  const owner = JSON.stringify([transport.endpoint, transport.authorityRevision, transport.generation,
    available, scope, scope === 'workspace' ? [sessionId, directory] : undefined, refresh]);
  const active = useRef(owner);
  active.current = owner;
  useEffect(() => {
    if (!available) return;
    const abort = new AbortController();
    const current = () => !abort.signal.aborted && active.current === owner;
    const params = scope === 'user' ? { target: { kind: 'user' as const } }
      : { target: { kind: 'workspace' as const, directory: directory! }, execution_session: sessionId };
    void client.request({ method: 'hooks/list', params }, 'hook_catalog', undefined, current, abort.signal)
      .then(({ rules }) => { if (current()) setRead({ owner, rules }); },
        error => {
          if (current()) setRead({ owner, failed: true, diagnostic: error instanceof RpcFailure && error.error.data?.kind === 'invalid_params'
            ? error.error.message.slice(0, 512).replace(/[\u0000-\u001f\u007f]/g, ' ') : undefined });
        });
    return () => abort.abort();
  }, [client, scope, sessionId, directory, owner, available]);
  const data = read?.owner === owner ? read : undefined;
  const rules = data && !('failed' in data) ? data.rules : undefined;
  const needle = query.trim().toLocaleLowerCase();
  const filteredRules = useMemo(() => {
    if (!rules) return [];
    return rules.filter(rule => {
      if (statusFilter === 'active' && rule.status !== 'active') return false;
      if (statusFilter === 'disabled' && rule.status === 'active') return false;
      if (!needle) return true;
      return [rule.id, rule.phase, rule.handler, rule.tool_id ?? '', rule.source_file, tx(`resources:hooks.${rule.status}`)]
        .some(field => field.toLocaleLowerCase().includes(needle));
    });
  }, [rules, statusFilter, needle, tx]);

  return (
    <section
      className={`primary-page ${catalogCss.surface}`}
      aria-label={tx('resources:hooks.title')}
      data-resource-module="hooks"
      data-coss-surface=""
    >
      <div className={catalogCss.library}>
        <header className={catalogCss.pageHead}>
          <div className="min-w-0">
            <h1 className={catalogCss.pageTitle}>{tx('resources:hooks.title')}</h1>
          </div>
          <Button variant="outline" size="coss-sm" onClick={() => setRefresh(value => value + 1)}>
            <RefreshCwIcon className="size-3.5" aria-hidden="true" />
            <span>{tx('resources:hooks.refresh')}</span>
          </Button>
        </header>

        <div className={catalogCss.controls}>
          <div className={catalogCss.controlsLeft}>
            <SegmentedControl size="sm" role="group" aria-label={tx('resources:scope.label')}>
              {(['user', 'workspace'] as const).map(value => (
                <SegmentedControlItem
                  key={value}
                  type="button"
                  aria-pressed={scope === value}
                  onClick={() => setScope(value)}
                >
                  {tx(value === 'user' ? 'resources:hooks.user' : 'resources:scope.workspace')}
                </SegmentedControlItem>
              ))}
            </SegmentedControl>
            {scope === 'workspace' && directory && (
              <Badge variant="outline" size="sm" title={directory} className="max-w-[260px] truncate font-mono">
                {directory}
              </Badge>
            )}
          </div>
          <div className={catalogCss.controlsRight}>
            <SegmentedControl size="sm" role="group" aria-label={tx('resources:hooks.filter-status')}>
              {(['all', 'active', 'disabled'] as const).map(filter => (
                <SegmentedControlItem
                  key={filter}
                  type="button"
                  aria-pressed={statusFilter === filter}
                  onClick={() => setStatusFilter(filter)}
                >
                  {tx(filter === 'all' ? 'resources:hooks.filter-all' : filter === 'active' ? 'resources:hooks.active' : 'resources:hooks.filter-disabled')}
                </SegmentedControlItem>
              ))}
            </SegmentedControl>
            <CatalogSearch label={tx('resources:search')} value={query} onChange={setQuery} />
          </div>
        </div>

        {!available || (data && 'failed' in data) ? (
          <Alert variant="error" role="status">
            <AlertCircleIcon className="size-4" aria-hidden="true" />
            <AlertTitle>{tx('resources:hooks.unavailable')}</AlertTitle>
            {data && 'failed' in data && data.diagnostic && (
              <AlertDescription className="break-words font-mono text-xs">{data.diagnostic}</AlertDescription>
            )}
          </Alert>
        ) : !rules ? (
          <CatalogListSkeleton label={tx('resources:loading')} />
        ) : rules.length === 0 ? (
          <Empty role="status">
            <EmptyMedia variant="icon">
              <WebhookIcon className="size-5" aria-hidden="true" />
            </EmptyMedia>
            <EmptyTitle>{tx('resources:hooks.empty')}</EmptyTitle>
          </Empty>
        ) : filteredRules.length === 0 ? (
          <Empty role="status">
            <EmptyMedia variant="icon">
              <WebhookIcon className="size-5" aria-hidden="true" />
            </EmptyMedia>
            <EmptyTitle>{tx('resources:no-results')}</EmptyTitle>
            <EmptyDescription>{query.trim() || tx('resources:hooks.filter-status')}</EmptyDescription>
          </Empty>
        ) : (
          <Frame>
            <FramePanel className="p-0 overflow-hidden">
              <Table className="coss-responsive-table">
                  <TableHeader>
                    <TableRow>
                      {(['id', 'phase', 'handler', 'tool', 'source', 'status'] as const).map(column => (
                        <TableHead scope="col" key={column}>{tx(`resources:hooks.${column}`)}</TableHead>
                      ))}
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {filteredRules.map(rule => (
                      <TableRow key={rule.id}>
                        <th scope="row" data-label={tx('resources:hooks.id')} className="px-3 py-2.5 text-left align-middle font-mono text-xs font-medium text-foreground wrap-anywhere">
                          {rule.id}
                        </th>
                        <TableCell data-label={tx('resources:hooks.phase')}>
                          <Badge variant="outline" size="sm">{rule.phase}</Badge>
                        </TableCell>
                        <TableCell data-label={tx('resources:hooks.handler')} className="font-mono text-xs text-muted-foreground">
                          {rule.handler}
                        </TableCell>
                        <TableCell data-label={tx('resources:hooks.tool')} className="font-mono text-xs text-muted-foreground">
                          {rule.tool_id ?? '—'}
                        </TableCell>
                        <TableCell data-label={tx('resources:hooks.source')}>
                          <span className="block text-xs font-medium text-foreground">
                            {tx(rule.source === 'user' ? 'resources:hooks.user' : 'resources:scope.workspace')}
                          </span>
                          <span
                            className="block max-w-56 truncate font-mono text-[11px] text-muted-foreground"
                            title={rule.source_file}
                            aria-label={rule.source_file}
                          >
                            {rule.source_file.split(/[\\/]/).pop()}
                          </span>
                        </TableCell>
                        <TableCell data-label={tx('resources:hooks.status')}>
                          <Badge variant={rule.status === 'active' ? 'success' : 'warning'} size="sm">
                            {tx(`resources:hooks.${rule.status}`)}
                          </Badge>
                        </TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
            </FramePanel>
          </Frame>
        )}
      </div>
    </section>
  );
}
