import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { ListFilterIcon, PlusIcon } from 'lucide-react';
import type { ComponentProps } from 'react';
import type { PluginDiagnostic, PluginDirectoryOperation, PluginListTarget, PluginSection } from '../../../../../protocol/app-server/v98';
import type { AppServerClient } from '../../../client/app-server';
import { useTranslation } from '../../../locale/react';
import { Button } from '@/components/ui/button';
import { CatalogViewSwitch, type CatalogView } from '../../../presentation/catalog/CatalogControls';
import { catalogCss } from '../../../presentation/catalog/catalogCss';
import { CatalogAlert } from '../../../presentation/catalog/CatalogFeedback';
import { CatalogHeader } from '../../../presentation/catalog/CatalogHeader';
import { Menu } from '../../../presentation/primitives/Menu';
import { CatalogListSkeleton } from '../../../presentation/primitives/Skeleton';
import { clientCatalogWorkspace, type WorkspaceAssociations } from '../../../workspaces/associations';
import type { WorkspaceAuthority } from '../../../workspaces/authority';
import { writeMembership } from '../../membership-write';
import { bindToolCatalog } from '../../tool-catalog';
import type { CatalogScope } from '../../../client/tool-catalog';
import { sameEndpoint } from '../../../../shared/workspaces/endpoint';
import type { PluginSourceMutation, ProductHostWorkspaces, WorkspacePluginOperation } from '../../../../shared/workspaces/host';
import { CatalogItem, CatalogGroup } from '../../../presentation/catalog/CatalogItem';
import { ResourceScopeControls } from '../shared/ResourceScopeControls';
import type { PluginFocus } from '../types';
import { PluginActions, PluginDetail, PluginDiagnostics, PluginIcon } from './PluginDetail';
import { PluginDirectoryForm, type PluginClientSource } from './PluginDirectoryForm';
import { pluginList, useActivations, usePluginCatalog, usePluginConnection } from './usePluginCatalog';

const sections: readonly PluginSection[] = ['references', 'skills', 'mcp', 'resources', 'diagnostics'];
const user = { kind: 'user' } as const;
type Scope = 'global' | 'workspace';
type PluginOperation = WorkspacePluginOperation extends infer Operation
  ? Operation extends WorkspacePluginOperation ? Omit<Operation, 'scope' | 'native' | 'execution_session'> : never : never;
type List = ReturnType<typeof pluginList>;
type HostCall = (operation: PluginOperation, current: () => boolean) => ReturnType<NonNullable<ProductHostWorkspaces['configureWorkspacePlugins']>>;

interface Props {
  visible: boolean; client: AppServerClient; host: ProductHostWorkspaces; authority: WorkspaceAuthority;
  associations: WorkspaceAssociations; initialWorkspace?: string; executionSession?: { id: string; cwd: string };
  pluginFocus?: PluginFocus;
}

export function PluginsPage({ visible, client, host, authority, associations, initialWorkspace, executionSession, pluginFocus }: Props) {
  const tx = useTranslation();
  const { state } = usePluginConnection(client);
  const catalog = useSyncExternalStore(authority.subscribeCatalog, authority.getCatalog);
  const links = useSyncExternalStore(associations.subscribe, associations.getSnapshot);
  useEffect(() => { if (visible) void authority.observe().catch(() => {}); }, [authority, visible]);
  const [scope, setScope] = useState<Scope>(pluginFocus?.scope === 'user' ? 'global' : pluginFocus || initialWorkspace ? 'workspace' : 'global');
  const [workspaceId, setWorkspace] = useState(pluginFocus?.workspaceId ?? initialWorkspace);
  const [focus, setFocus] = useState(pluginFocus);
  const [requestedFocus, setRequestedFocus] = useState(pluginFocus);
  if (requestedFocus !== pluginFocus) {
    setRequestedFocus(pluginFocus);
    if (pluginFocus) {
      setScope(pluginFocus.scope === 'user' ? 'global' : 'workspace');
      if (pluginFocus.scope === 'workspace') setWorkspace(pluginFocus.workspaceId ?? initialWorkspace);
    }
    setFocus(pluginFocus);
  }
  const workspace = catalog?.workspaces.find(row => row.id === workspaceId);
  const association = executionSession && links.entries.get(executionSession.id);
  const clientWorkspaceId = clientCatalogWorkspace(association);
  const clientWorkspace = catalog?.workspaces.find(row => row.id === clientWorkspaceId);
  const matchingHost = sameEndpoint(state.endpoint, catalog?.endpoint) && sameEndpoint(links.catalog?.endpoint, catalog?.endpoint)
    && links.catalog?.authorityId === catalog?.authorityId;
  const execution = matchingHost && executionSession && clientWorkspace && association?.cwd === executionSession.cwd ? executionSession : undefined;
  const clientSource: PluginClientSource | undefined = execution && clientWorkspace && (scope === 'global' || clientWorkspace.id === workspace?.id)
    ? { label: clientWorkspace.displayName, directory: execution.cwd, session: execution.id } : undefined;
  const bound = scope === 'workspace' && workspace?.id === clientWorkspaceId ? execution : undefined;
  const clientOnly = !!bound && association?.status === 'unavailable';
  const awaiting = scope === 'workspace' && !!executionSession && workspace?.id === initialWorkspace && (!association || association.status === 'pending' || association.status === 'refreshing');
  const hostId = catalog?.authorityId;
  const location = workspace?.location;
  const id = workspace?.id;
  const native = state.authorityId;
  const endpoint = state.endpoint;
  const hostCall = useMemo<HostCall | undefined>(() => {
    if (scope !== 'workspace' || clientOnly || !id || !native || !endpoint || !host.configureWorkspacePlugins) return;
    const admission = authority.capture();
    if (!admission || !sameEndpoint(admission.scope.endpoint, endpoint)) return;
    return (operation, current) => {
      if (!current() || !admission.current() || authority.getCatalog()?.workspaces.find(row => row.id === id)?.location !== location) {
        return Promise.reject(new Error(tx('resources:scope.unavailable')));
      }
      return host.configureWorkspacePlugins!(id, endpoint, {
        ...operation, scope: admission.scope, native, execution_session: bound?.id,
        expected_directory: operation.expected_directory ?? bound?.cwd,
      });
    };
  }, [scope, clientOnly, id, native, endpoint, host, authority, hostId, location, bound?.id, bound?.cwd, tx]);
  const directTarget = useMemo<PluginListTarget | undefined>(() => scope === 'global' ? user
    : clientOnly && bound ? { kind: 'workspace', directory: bound.cwd, execution_session: bound.id } : undefined,
  [scope, clientOnly, bound?.id, bound?.cwd]);
  const toolCatalog = useMemo(() => {
    if (awaiting || scope === 'workspace' && !id) return;
    return bindToolCatalog({ client, host: () => host, hostAuthority: authority.capture(),
      workspaceId: scope === 'workspace' ? id : undefined, expectedDirectory: bound?.cwd,
      executionSession: scope === 'workspace' ? bound : execution, clientDirectory: clientOnly ? bound?.cwd : undefined }).scope;
  }, [client, host, authority, scope, state.generation, awaiting, id, location, hostId, bound?.id, bound?.cwd, execution?.id, execution?.cwd, clientOnly]);
  const read = useMemo<List | undefined>(() => {
    if (awaiting) return;
    if (directTarget) return pluginList(client, directTarget);
    if (hostCall) return async (query, current) => {
      const result = await hostCall({ kind: 'plugin_list', query }, current);
      if (result.kind !== 'plugin_list') throw new Error(tx('resources:scope.unavailable'));
      return result.page;
    };
  }, [awaiting, directTarget, client, hostCall, tx]);
  const returnToControl = useRef<'tab' | 'chooser' | undefined>(undefined);
  const focusControls = useCallback((root: HTMLDivElement | null) => {
    if (!root || !returnToControl.current) return;
    const selector = returnToControl.current === 'tab' ? '[role="tab"][aria-selected="true"]' : 'button[aria-haspopup="menu"]';
    returnToControl.current = undefined;
    root.querySelector<HTMLButtonElement>(selector)?.focus();
  }, []);
  const changeScope = (next: Scope) => {
    if (scope !== next) returnToControl.current = 'tab';
    setFocus(undefined);
    setScope(next);
  };
  const scopeLabel = scope === 'global' ? tx('resources:scope.global') : workspace?.displayName ?? tx('resources:scope.workspace');
  const key = JSON.stringify([scope, scope === 'workspace' ? [hostId, id, location, bound?.cwd] : null, endpoint, native, state.authorityRevision]);
  const activations = useActivations(key, client, read);
  return <PluginInventory executionSession={bound?.id} key={key} activations={activations}
    client={client} visible={visible} read={read} hostCall={hostCall} directTarget={directTarget} toolCatalog={toolCatalog} scope={scope}
    scopeLabel={scopeLabel} unavailable={tx(scope === 'global' || workspaceId ? 'resources:scope.unavailable'
      : catalog?.workspaces.length ? 'resources:scope.required' : 'resources:scope.empty')} clientSource={clientSource} focus={focus} setFocus={setFocus} awaiting={awaiting}
    scopeControls={<ResourceScopeControls tab={scope} setTab={changeScope} workspaces={catalog?.workspaces ?? []} workspace={workspace}
      controlsRef={focusControls} pick={id => {
        if (workspace?.id !== id) returnToControl.current = 'chooser';
        setFocus(undefined);
        setWorkspace(id);
      }} />}
    openGlobal={binding => { setScope('global'); setFocus({ scope: 'user', binding }); }} />;
}

function PluginInventory({ executionSession, activations, client, visible, read, hostCall, directTarget, toolCatalog, scope, scopeLabel, unavailable, clientSource, focus, setFocus, scopeControls, openGlobal, awaiting }: {
  executionSession?: string; activations: ReturnType<typeof useActivations>; client: AppServerClient; visible: boolean; read?: List; hostCall?: HostCall; directTarget?: PluginListTarget; toolCatalog?: CatalogScope;
  scope: Scope; scopeLabel: string; unavailable: string; clientSource?: PluginClientSource; focus?: PluginFocus; setFocus: (focus: PluginFocus | undefined) => void;
  scopeControls: React.ReactNode; openGlobal: (binding: string) => void; awaiting: boolean;
}) {
  const tx = useTranslation();
  const targetScope = scope === 'global' ? 'user' : 'workspace';
  const binding = focus?.binding;
  const activation = activations.state;
  const catalog = usePluginCatalog(client, visible ? read : undefined, binding, sections, activation?.observation);
  const { page, details } = catalog;
  const editable = catalog.editable && !activation?.saving;
  const pending = activation?.saving || (catalog.loading && activation?.observation !== catalog.observation)
    ? activation?.desired : undefined;
  const acknowledged = pending && activation?.observation?.generation === client.getSnapshot().generation
    ? activation?.observation?.revision : undefined;
  const rows = page?.data.flatMap(row => {
    if (row.kind !== 'entry') return [];
    const desired = activation?.failures.has(row.item.binding) ? undefined : pending?.get(row.item.binding);
    return [desired === undefined ? row.item : { ...row.item, desired_enabled: desired }];
  }) ?? [];
  const focused = rows.find(row => row.binding === binding);
  const linkedSource = focus?.source;
  const observedSource = (focused?.effective_ref ?? focused?.installation)?.source;
  const matching = !linkedSource || observedSource?.scope === linkedSource.scope
    && observedSource?.authority === linkedSource.authority && observedSource?.binding === linkedSource.binding;
  const entry = matching ? focused : undefined;
  const [filter, setFilter] = useState('all');
  const [filterOpen, setFilterOpen] = useState(false);
  const [query, setQuery] = useState('');
  const [view, setView] = useState<CatalogView>('cards');
  const [importing, setImporting] = useState(false);
  const [notice, setNotice] = useState<'saved' | 'imported' | 'removed' | 'refreshed' | 'same-version'>();
  const [importDiagnostics, setImportDiagnostics] = useState<PluginDiagnostic[]>([]);
  const heading = useRef<HTMLHeadingElement>(null);
  const detail = useRef<HTMLDivElement>(null);
  useEffect(() => { if (entry) detail.current?.querySelector<HTMLButtonElement>('header button')?.focus(); }, [entry?.binding]);
  const returnFocus = useRef(false);
  const back = () => { returnFocus.current = true; setFocus(undefined); };
  useEffect(() => {
    if (!binding && returnFocus.current) { returnFocus.current = false; heading.current?.focus(); }
  }, [binding]);
  const dispatch = async (mutation: PluginSourceMutation, revision: string, current: () => boolean) => {
    if (hostCall && page?.target.kind === 'workspace') {
      const result = await hostCall({ kind: 'plugin_write', expected_directory: page.target.directory, expected_revision: revision, mutation }, current);
      if (result.kind === 'plugin_write') {
        if (current()) client.toolCatalog.configurationCommitted(mutation);
        return result;
      }
    } else if (directTarget && directTarget.kind !== 'session') {
      const { execution_session, ...target } = directTarget.kind === 'workspace' ? directTarget : { ...directTarget, execution_session: undefined };
      const result = await client.request({ method: 'configuration/sourceWrite', params: { target, execution_session, expected_revision: revision, mutation } }, 'sources_written', undefined, current);
      if (current()) client.toolCatalog.configurationCommitted(mutation);
      return result;
    }
    throw new Error(tx('resources:scope.unavailable'));
  };
  const send = (mutation: PluginSourceMutation, revision: string, current: () => boolean, followUp?: PluginSourceMutation) => {
    if (mutation.kind !== 'config' || !page || page.target.kind === 'session' || !read) return dispatch(mutation, revision, current);
    const target = page.target;
    return writeMembership(client, target, 'plugin', revision, async () => {
      const fresh = await read({ limit: 1 }, current, new AbortController().signal);
      if (!fresh.document_revision || (fresh.authority !== 'server' && fresh.authority !== 'client') ||
        (target.kind === 'workspace' && (fresh.target.kind !== 'workspace' || fresh.target.directory !== target.directory))) {
        throw new Error(tx('resources:scope.unavailable'));
      }
      return fresh.document_revision;
    }, async expected => {
      const receipt = await dispatch(mutation, expected, current);
      return followUp && current() ? dispatch(followUp, receipt.revision, current) : receipt;
    });
  };
  const write = (mutation: PluginSourceMutation, after: (diagnostics: PluginDiagnostic[]) => void, followUp?: PluginSourceMutation) => {
    const revision = mutation.kind === 'config' ? page?.document_revision : page?.directory_revision;
    if (!page || !revision) return Promise.resolve(false);
    return catalog.run(current => send(mutation, revision, current, followUp), receipt => after(receipt.diagnostics ?? []));
  };
  const directory = (operation: PluginDirectoryOperation, after: (diagnostics: PluginDiagnostic[]) => void) => write({ kind: 'plugin_directory', operation }, after);
  const refresh = (binding: string, expected_revision: string, force: boolean) => {
    const params = { binding, expected_revision, force };
    void catalog.run(async current => {
      if (hostCall && page?.target.kind === 'workspace') {
        const receipt = await hostCall({ kind: 'plugin_refresh', expected_directory: page.target.directory, refresh: params }, current);
        if (receipt.kind === 'plugin_refresh') return receipt.result.changed;
      } else if (directTarget) {
        const { result } = await client.request({ method: 'plugin/refresh', params: { ...params, target: directTarget } }, 'plugin_refreshed', undefined, current);
        return result.changed;
      }
      throw new Error(tx('resources:scope.unavailable'));
    }, changed => {
      if (changed || force) client.toolCatalog.invalidate();
      setNotice(changed ? 'refreshed' : 'same-version');
    });
  };
  const messages = <>
    {!catalog.connected && <CatalogAlert tone="warning">{tx('resources:plugins.disconnected')}</CatalogAlert>}
    {catalog.stale && (!catalog.connected || catalog.readError || page?.authority === 'last_observed') && <CatalogAlert tone="warning">{tx('resources:plugins.last-observed')}</CatalogAlert>}
    {page?.authority === 'unavailable' && <CatalogAlert tone="warning">{tx('resources:scope.unavailable')}</CatalogAlert>}
    {activation && [...activation.failures].map(([id, failure]) => <CatalogAlert key={id}>
      <code>{id}</code>{' '}{failure.uncertain && <>{tx('resources:plugins.write-failed')}{' '}</>}{failure.message}
    </CatalogAlert>)}
    {catalog.error && <CatalogAlert>{catalog.uncertain && <>{tx('resources:plugins.write-failed')}{' '}</>}{catalog.error}</CatalogAlert>}
    <div role="status">{!catalog.error && notice && <>
      <p className={catalogCss.banner}>{tx(`resources:plugins.notice-${notice}`)}</p>
      {notice === 'imported' && <PluginDiagnostics diagnostics={importDiagnostics} />}
    </>}</div>
  </>;
  const needle = query.trim().toLocaleLowerCase();
  const matches = rows.filter(row => {
    if (filter !== 'all' && row.desired_enabled !== (filter === 'enabled')) return false;
    const origin = (row.effective_ref ?? row.installation)?.source.scope ?? row.owner;
    return [row.binding, row.metadata?.name, row.metadata?.version, row.metadata?.description,
      origin && tx(`resources:plugins.origin-${origin}`)].some(value => value?.toLocaleLowerCase().includes(needle));
  });
  const groups = new Map<string, typeof matches>();
  for (const row of matches) {
    const label = row.metadata?.category ?? scopeLabel;
    const group = groups.get(label) ?? [];
    group.push(row);
    groups.set(label, group);
  }
  if (!groups.size) groups.set(scopeLabel, []);
  const open = (id: string) => { setNotice(undefined); setFocus({ scope: targetScope, binding: id }); };
  const actions = (row: typeof rows[number], observed: NonNullable<typeof page>, fromList = false): ComponentProps<typeof PluginActions> => ({
    entry: row, page: observed, details: fromList ? undefined : details, enabled: editable, scope: targetScope, scopeLabel,
    saving: pending?.has(row.binding), canActivate: catalog.editable || !!acknowledged,
    activate: mutation => {
      setNotice(undefined);
      if (observed.document_revision) void activations.enqueue(mutation, row.desired_enabled, acknowledged ?? observed.document_revision, send, !!pending);
    },
    edit: (mutation, followUp) => write({ kind: 'config', mutation }, () => setNotice('saved'), followUp && { kind: 'config', mutation: followUp }),
    refresh: force => { if (row.refresh_revision) refresh(row.binding, row.refresh_revision, force); },
    remove: () => row.installation_revision ? directory({ kind: 'remove', binding: row.binding, expected_installation: row.installation_revision }, () => {
      setNotice('removed'); back();
    }) : Promise.resolve(false),
    open: fromList ? () => open(row.binding) : undefined, global: openGlobal,
  });
  const title = tx('resources:plugins.title');
  return <section className={`primary-page ${catalogCss.surface}`} aria-label={title} hidden={!visible} inert={!visible}
    data-resource-module="plugins" data-lifecycle={page ? 'ready' : catalog.readError ? 'failed' : 'loading'}>
    {entry && page ? <div ref={detail} className="flex flex-col flex-1 min-h-0 min-w-0" key={entry.binding}>
      <PluginDetail client={client} executionSession={executionSession} actions={actions(entry, page)} back={back} toolCatalog={visible ? toolCatalog : undefined}>{messages}</PluginDetail>
    </div> : <div className={catalogCss.library}>
      <CatalogHeader title={title} titleRef={heading} query={query} onQuery={setQuery}
        refreshLabel={tx('resources:plugins.reload-list')} refreshDisabled={!read || !catalog.connected || catalog.busy || !!activation?.saving}
        onRefresh={() => { setNotice(undefined); catalog.refresh(); }}>
        <Button variant="default" disabled={!editable || !page?.directory_revision} onClick={() => setImporting(true)}>
          <PlusIcon className="size-3.5" aria-hidden="true" />
          <span>{tx('resources:plugins.import')}</span>
        </Button>
      </CatalogHeader>
      <div className={catalogCss.controls}>
        {scopeControls}
        <div className={catalogCss.controlsRight}>
          <CatalogViewSwitch view={view} onChange={setView} />
          <Menu open={filterOpen} onClose={() => setFilterOpen(false)} autoFocus
            items={(['all', 'enabled', 'disabled'] as const).map(id => ({ id, label: tx(`resources:plugins.${id}`) }))}
            onSelect={id => { setFilter(id); setFilterOpen(false); }}
            anchor={<Button variant={filter === 'all' ? 'ghost' : 'secondary'} size="icon-sm" aria-label={tx('resources:plugins.filter')}
              aria-expanded={filterOpen} aria-haspopup="menu" onClick={() => setFilterOpen(!filterOpen)}><ListFilterIcon /></Button>} />
        </div>
      </div>
      <div role="tabpanel" aria-label={tx(`resources:scope.${scope}`)}>
        {messages}
        {!read && !awaiting && catalog.connected && <p role="status" className={catalogCss.state}>{unavailable}</p>}
        {binding && page && !catalog.loading && !entry && <p role="status" className={catalogCss.banner}>{tx('resources:plugins.reference-unavailable', { p0: binding })}</p>}
        {(awaiting || catalog.loading) && !page ? <CatalogListSkeleton label={tx('resources:loading')} /> : page && <>
          <PluginDiagnostics diagnostics={page.diagnostics} />
          {[...groups].map(([group, items]) => <CatalogGroup key={group} label={group} count={items.length} view={view}
            empty={tx(needle || filter !== 'all' ? 'settings:catalog.no-results' : 'resources:plugins.empty')}>
            {items.map(row => <CatalogItem key={row.binding} name={row.metadata?.name ?? row.binding}
              subtitle={row.relationship === 'inherited' ? tx('resources:plugins.relationship-inherited') : undefined} icon={<PluginIcon entry={row} />}
              diagnostic={row.relationship === 'invalid' || row.relationship === 'unavailable' || row.relationship === 'collision'
                ? tx(`resources:plugins.relationship-${row.relationship}`) : row.diagnostics.some(item => item.severity === 'error')
                  ? tx('resources:plugins.component-errors') : undefined}
              description={row.metadata?.description || row.metadata?.version || row.binding} onOpen={() => open(row.binding)}
              controls={<PluginActions {...actions(row, page, true)} />} />)}
          </CatalogGroup>)}
        </>}
      </div>
      {importing && <PluginDirectoryForm scope={scopeLabel} clientSource={clientSource} busy={catalog.busy} editable={editable && !!page?.directory_revision}
        close={() => setImporting(false)} submit={async (binding, source) => {
          if (!await directory({ kind: 'import', binding, source }, diagnostics => {
            setImportDiagnostics(diagnostics); setNotice('imported'); setImporting(false);
          })) throw new Error();
        }} />}
    </div>}
  </section>;
}
