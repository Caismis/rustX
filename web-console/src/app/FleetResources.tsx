import { useState, useSyncExternalStore } from 'react';
import { FolderIcon, MessageSquareIcon, RefreshCwIcon, SearchIcon } from 'lucide-react';
import type { Fleet } from '../../../protocol/app-server/v104';
import type { AppServerClient } from '../client/app-server';
import { actionError } from '../bindings/action-error';
import { displayText } from '../locale/translation';
import { useTranslation } from '../locale/react';
import type { ProductHostWorkspaces } from '../../shared/workspaces/host';
import type { WorkspaceAssociations } from '../workspaces/associations';
import { Modal } from '../presentation/primitives/Modal';
import { EnumSelect } from '../presentation/primitives/EnumSelect';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Checkbox } from '@/components/ui/checkbox';
import { Empty, EmptyHeader, EmptyTitle } from '@/components/ui/empty';
import { InputGroup, InputGroupAddon, InputGroupInput } from '@/components/ui/input-group';
import { Spinner } from '@/components/ui/spinner';
import { cleanup, outcome, readResources, resourceKey, type Attempt, type Outcome, type ResourceKey, type ResourceRow } from './fleet-resources';
import { fleetCss } from './fleetCss';
import { useReadSnapshot } from './useReadSnapshot';

export type FleetWorkspaces = { host: ProductHostWorkspaces; associations: WorkspaceAssociations };
type Filters = { fleet: string; creator: string; membership: string; workspace: string };
const ANY = '*', NONE = '-';
const unfiltered: Filters = { fleet: ANY, creator: ANY, membership: ANY, workspace: ANY };
const noAssociations = { subscribe: () => () => {}, getSnapshot: () => undefined };
const badge: Record<Outcome, 'success' | 'warning' | 'error' | 'secondary'> = {
  removed: 'success', cleanup_pending: 'warning', unverified: 'warning', failed: /* i18n-raw: badge variant identity */ 'error', uncertain: 'warning', retryable: 'secondary', review: 'secondary',
};

export function FleetResources({ client, fleets, workspaces, openFleet }: { client: AppServerClient; fleets?: readonly Fleet[]; workspaces?: FleetWorkspaces; openFleet: (id: string) => void }) {
  const tx = useTranslation();
  const [query, search] = useState('');
  const [refresh, reload] = useState(0);
  const [filters, filter] = useState(unfiltered);
  const [selected, select] = useState<ReadonlyMap<ResourceKey, ResourceRow>>(new Map());
  const [reviewing, review] = useState(false);
  const [progress, setProgress] = useState<{ done: number; count: number }>();
  const [attempts, record] = useState<ReadonlyMap<ResourceKey, Attempt>>(new Map());
  const associations = workspaces?.associations ?? noAssociations;
  const catalog = useSyncExternalStore(associations.subscribe, associations.getSnapshot)?.catalog;
  const result = useReadSnapshot<{ rows: Map<ResourceKey, ResourceRow>; revision: number } | { error: string; revision: number }>((signal, publish) => {
    readResources(client, signal).then(rows => publish({ rows, revision: refresh }), cause => publish({ error: actionError(cause), revision: refresh }));
  }, [client], true, String(refresh));
  const loading = !result || result.revision !== refresh;
  const rows = result && 'rows' in result ? result.rows : undefined;
  const rowsAfterSettlement = (attempt: Attempt) => !loading && rows && result && result.revision >= attempt.readAfterSettlement ? rows : undefined;
  const outcomes = new Map([...attempts].map(([key, attempt]) => [key, outcome(attempt, rowsAfterSettlement(attempt))]));
  const managed = (id: string) => !!catalog?.workspaces.find(row => row.id === id)?.managed;
  const hostDeletes = (row: ResourceRow) => row.kind === 'session' || (!!workspaces?.host.deleteManagedWorkspace && !!catalog?.workspaceManagement && managed(row.id));
  const unresolved = (row: ResourceRow) => ['uncertain', 'unverified'].includes(outcomes.get(resourceKey(row)) ?? '');
  const canDelete = (row: ResourceRow) => !row.blocked && !unresolved(row) && hostDeletes(row) && (row.kind === 'workspace' || !!row.revision);
  const stillDeletable = (row: ResourceRow) => {
    const current = rows?.get(resourceKey(row));
    return current && current.revision === row.revision && canDelete(current);
  };
  const chosen = [...selected.values()].filter(stillDeletable);
  const chosenKeys = new Set(chosen.map(resourceKey));
  const running = !!progress;

  const fleetName = (id: string) => fleets?.find(team => team.fleet_id === id)?.name ?? id;
  const workspaceName = (id: string) => catalog?.workspaces.find(row => row.id === id)?.displayName
    ?? rows?.get(`workspace:${id}`)?.name ?? id;
  const all = [...(rows?.values() ?? [])];
  const options = (pairs: [string, string][]) => [...new Map(pairs)].sort((a, b) => a[1].localeCompare(b[1])).map(([value, label]) => ({ value, label }));
  const origins = options(all.flatMap(row => row.origin ? [[row.origin.fleet_id, row.origin.fleet_name]] : []));
  const creators = options(all.flatMap(row => row.origin ? [[row.origin.creator_session, row.origin.creator_name]] : []));
  const spaces = options(all.flatMap(row => row.workspace_id ? [[row.workspace_id, workspaceName(row.workspace_id)]] : []));
  const matches = (row: ResourceRow) =>
    (filters.fleet === ANY || (row.origin?.fleet_id ?? NONE) === filters.fleet)
    && (filters.creator === ANY || (row.origin?.creator_session ?? NONE) === filters.creator)
    && (filters.membership === ANY || (filters.membership === NONE) === (!row.current_fleet_id))
    && (filters.workspace === ANY || (row.workspace_id ?? NONE) === filters.workspace);
  const needle = query.trim().toLowerCase();
  const visible = all.filter(row => matches(row) && (!needle || row.name.toLowerCase().includes(needle) || row.id.toLowerCase().startsWith(needle)));
  const selectable = visible.filter(canDelete);
  const allSelected = selectable.length > 0 && selectable.every(row => chosenKeys.has(resourceKey(row)));
  const toggle = (rowsToChange: ResourceRow[], on: boolean) => select(previous => {
    const next = new Map(previous);
    for (const row of rowsToChange) if (on) next.set(resourceKey(row), row); else next.delete(resourceKey(row));
    return next;
  });
  const retryable = [...attempts].filter(([key]) => outcomes.get(key) === 'retryable').flatMap(([key]) => rows?.get(key) ?? []);

  async function run(items: ResourceRow[]) {
    review(false);
    const readAfterSettlement = refresh + 1;
    const mutation = workspaces && catalog ? workspaces.associations.captureMutation(catalog) : undefined;
    const generation = client.getSnapshot().generation;
    const current = () => client.getSnapshot().generation === generation;
    const target = { client, current, workspaces: workspaces && { host: workspaces.host, mutation, managed } };
    setProgress({ done: 0, count: items.length });
    let sessions = false;
    for (const [index, row] of items.entries()) {
      const attempt = await cleanup(target, row);
      sessions ||= row.kind === 'session' && attempt.settlement !== 'rejected';
      record(previous => new Map(previous).set(resourceKey(row), { ...attempt, readAfterSettlement }));
      setProgress({ done: index + 1, count: items.length });
    }
    select(new Map());
    setProgress(undefined);
    reload(readAfterSettlement);
    if (sessions && current()) void client.listSessions().catch(() => {});
  }

  const filterSelect = (key: keyof Filters, label: string, any: string, choices: { value: string; label: string }[], none?: string) =>
    <EnumSelect label={label} value={filters[key]} className="w-auto min-w-40 max-w-60" disabled={running}
      options={[{ value: ANY, label: any }, ...choices, ...(none ? [{ value: NONE, label: none }] : [])]}
      onChange={value => filter(previous => ({ ...previous, [key]: value }))}/>;
  const kindLabel = (row: ResourceRow) => tx(row.kind === 'session' ? 'sidebar:fleet.resources.session' : 'sidebar:fleet.resources.workspace');
  const originLabel = (row: ResourceRow) => row.origin
    ? tx('sidebar:fleet.resources.createdBy', { creator: row.origin.creator_name, fleet: row.origin.fleet_name })
    : tx('sidebar:fleet.resources.createdDirectly');

  return <section className="flex min-h-0 flex-1 flex-col" aria-labelledby="fleet-resources-title">
    <header className={fleetCss.header}>
      <div className={fleetCss.heading}>
        <h2 id="fleet-resources-title" className={fleetCss.title}>{tx('sidebar:fleet.resources.title')}</h2>
      </div>
      <div className={fleetCss.actions}>
        <InputGroup className="w-60 max-sm:w-full">
          <InputGroupAddon align="inline-start"><SearchIcon className="size-3.5 text-muted-foreground" aria-hidden="true"/></InputGroupAddon>
          <InputGroupInput type="search" size="sm" aria-label={tx('sidebar:fleet.resources.search')} placeholder={tx('sidebar:fleet.resources.search')} value={query} onChange={event => search(event.target.value)}/>
        </InputGroup>
        <Button variant="outline" aria-label={tx('sidebar:fleet.resources.refresh')} disabled={running || loading} onClick={() => reload(value => value + 1)}><RefreshCwIcon aria-hidden="true"/>{tx('resources:refresh')}</Button>
        <Button disabled={running || loading || !chosen.length} onClick={() => review(true)}>{tx('sidebar:fleet.resources.review', { count: chosen.length })}</Button>
      </div>
    </header>
    <div className={fleetCss.notices}>
      {result && 'error' in result && <Alert variant="error"><AlertDescription>{result.error}</AlertDescription></Alert>}
      {progress && <p role="status" className={fleetCss.hint}>{tx('sidebar:fleet.resources.running', progress)}</p>}
      {attempts.size > 0 && <Alert variant={[...outcomes.values()].some(value => value === 'uncertain' || value === 'unverified') ? 'warning' : 'info'} role="status">
        <AlertTitle>{tx('sidebar:fleet.resources.results')} ({attempts.size})</AlertTitle>
        <AlertDescription>
          <ul className="m-0 grid list-none gap-1 p-0" aria-label={tx('sidebar:fleet.resources.results')}>{[...attempts].map(([key, attempt]) => {
            const value = outcomes.get(key)!;
            return <li key={key} className="flex min-w-0 flex-wrap items-center gap-2">
              <span className="min-w-0 truncate">{kindLabel(attempt.row)} · {attempt.row.name}</span>
              <Badge variant={badge[value]}>{tx(`sidebar:fleet.resources.outcome.${value}`)}</Badge>
              {attempt.message && value !== 'removed' && <span className="min-w-0 wrap-anywhere text-xs">{displayText(tx, attempt.message)}</span>}
            </li>;
          })}</ul>
          {[...outcomes.values()].includes('uncertain') && <p className="m-0 mt-2">{tx('sidebar:fleet.resources.uncertain')}</p>}
          <div className="mt-2 flex flex-wrap gap-2">
            {retryable.length > 0 && <Button size="sm" variant="outline" disabled={running || loading} onClick={() => { select(new Map(retryable.map(row => [resourceKey(row), row]))); review(true); }}>
              {tx('sidebar:fleet.resources.retry', { count: retryable.length })}</Button>}
            <Button size="sm" variant="ghost" disabled={running} onClick={() => record(new Map([...attempts].filter(([key]) => ['uncertain', 'unverified'].includes(outcomes.get(key)!))))}>
              {tx('sidebar:fleet.resources.clear')}</Button>
          </div>
        </AlertDescription>
      </Alert>}
    </div>
    <div className={fleetCss.scroll}>
      <div className={fleetCss.toolbar} role="group" aria-label={tx('sidebar:fleet.resources.filters')}>
        {filterSelect('fleet', tx('sidebar:fleet.resources.originFleet'), tx('sidebar:fleet.resources.anyFleet'), origins, tx('sidebar:fleet.resources.noFleet'))}
        {filterSelect('creator', tx('sidebar:fleet.resources.creator'), tx('sidebar:fleet.resources.anyCreator'), creators, tx('sidebar:fleet.resources.direct'))}
        {filterSelect('membership', tx('sidebar:fleet.resources.membership'), tx('sidebar:fleet.resources.anyMembership'), [{ value: 'member', label: tx('sidebar:fleet.resources.member') }], tx('sidebar:fleet.resources.unassigned'))}
        {filterSelect('workspace', tx('sidebar:fleet.resources.workspaceFilter'), tx('sidebar:fleet.resources.anyWorkspace'), spaces, tx('sidebar:fleet.resources.noWorkspace'))}
      </div>
      {!rows ? loading && <Spinner className="mx-auto my-4" aria-label={tx('sidebar:fleet.resources.loading')}/>
        : !visible.length ? <Empty><EmptyHeader><EmptyTitle>{tx(all.length ? 'sidebar:fleet.resources.noMatches' : 'sidebar:fleet.resources.empty')}</EmptyTitle></EmptyHeader></Empty>
        : <>
          <label className="mb-2 flex items-center gap-2 px-2 text-[13px] text-muted-foreground">
            <Checkbox checked={allSelected} disabled={running || !selectable.length} onCheckedChange={checked => toggle(selectable, !!checked)}/>{tx('sidebar:fleet.resources.selectAll')}
          </label>
          {(['session', 'workspace'] as const).map(kind => visible.some(row => row.kind === kind) && <section key={kind} className="mb-6 grid gap-2" aria-labelledby={`fleet-resources-${kind}`}>
          <h3 id={`fleet-resources-${kind}`} className={fleetCss.groupTitle}>{tx(kind === 'session' ? 'sidebar:fleet.resources.sessions' : 'sidebar:fleet.resources.workspaces')}<span className="text-muted-foreground">{visible.filter(row => row.kind === kind).length}</span></h3>
          <ul className={fleetCss.rows}>{visible.filter(row => row.kind === kind).map(row => {
            const key = resourceKey(row);
            const Icon = row.kind === 'session' ? MessageSquareIcon : FolderIcon;
            const unavailable = !row.blocked && !hostDeletes(row) ? tx('sidebar:fleet.resources.workspaceUnavailable') : undefined;
            return <li key={key} className={fleetCss.row}>
              <Checkbox aria-label={tx('sidebar:fleet.resources.select', { name: row.name })} checked={chosenKeys.has(key)} disabled={running || !canDelete(row)}
                onCheckedChange={checked => toggle([row], !!checked)}/>
              <span className="flex size-9 flex-none items-center justify-center rounded-lg bg-muted text-muted-foreground" aria-hidden="true"><Icon className="size-4"/></span>
              <div className="min-w-0 flex-1">
                <div className="truncate font-semibold">{row.name}</div>
                <div className="flex min-w-0 flex-wrap gap-x-2 text-[13px] leading-5 text-muted-foreground">
                  <span>{originLabel(row)}</span>
                  {row.current_fleet_id && <span>{tx('sidebar:fleet.resources.memberOf', { fleet: fleetName(row.current_fleet_id) })}</span>}
                  {row.kind === 'session' && row.workspace_id && <span>{workspaceName(row.workspace_id)}</span>}
                </div>
                {(row.blocked || unavailable) && <div className="flex flex-wrap items-center gap-2 text-[13px] leading-5 text-warning-foreground wrap-anywhere">{row.blocked ?? unavailable}
                  {row.blocked && row.current_fleet_id && <Button size="xs" variant="ghost" onClick={() => openFleet(row.current_fleet_id!)}>{tx('sidebar:fleet.resources.openFleet')}</Button>}
                </div>}
              </div>
            </li>;
          })}</ul>
          </section>)}
        </>}
    </div>
    {reviewing && <Modal open title={tx('sidebar:fleet.resources.confirmTitle', { count: chosen.length })} closeLabel={tx('sidebar:fleet.cancel')} onClose={() => review(false)}
      description={tx('sidebar:fleet.resources.confirmHint')}
      footer={<><Button variant="outline" onClick={() => review(false)}>{tx('sidebar:fleet.cancel')}</Button>
        <Button variant="destructive" disabled={!chosen.length} onClick={() => void run(chosen)}>{tx('sidebar:fleet.resources.confirm', { count: chosen.length })}</Button></>}>
      <ul className="m-0 grid max-h-80 list-none gap-2 overflow-y-auto p-0" aria-label={tx('sidebar:fleet.resources.preview')}>{chosen.map(row => <li key={resourceKey(row)} className="min-w-0">
        <div className="truncate font-medium">{kindLabel(row)} · {row.name}</div>
      </li>)}</ul>
    </Modal>}
  </section>;
}
