import { useCallback, useState, useSyncExternalStore } from 'react';
import { useSelector } from '@xstate/react';
import { Braces, HardDrive } from 'lucide-react';
import type { PythonAction, PythonOutcome, SourceScope } from '../../../../../protocol/app-server/v101';
import type { ProductHostWorkspaces } from '../../../../shared/workspaces/host';
import { sameEndpoint } from '../../../../shared/workspaces/endpoint';
import type { AppServerClient } from '../../../client/app-server';
import { clientCatalogWorkspace, type WorkspaceAssociations } from '../../../workspaces/associations';
import type { WorkspaceAuthority } from '../../../workspaces/authority';
import { useTranslation } from '../../../locale/react';
import { Button } from '@/components/ui/button';
import { CatalogViewSwitch, type CatalogView } from '../../../presentation/catalog/CatalogControls';
import { CatalogHeader, CatalogAction } from '../../../presentation/catalog/CatalogHeader';
import { CatalogGroup, CatalogItem } from '../../../presentation/catalog/CatalogItem';
import { CatalogAlert } from '../../../presentation/catalog/CatalogFeedback';
import { catalogCss as css } from '../../../presentation/catalog/catalogCss';
import { CardMenu } from '../../../presentation/catalog/CardMenu';
import { CatalogListSkeleton } from '../../../presentation/primitives/Skeleton';
import { EnumSelect } from '../../../presentation/primitives/EnumSelect';
import { SettingsBackButton } from '../../../presentation/settings/SettingsPageShell';
import { SettingsActorContext, useSettingsTarget } from '../../settings/machines/react';
import { configAuthoring, userSettingsTarget, workspaceSettingsTarget } from '../../settings/projection';
import { SourceContext } from '../../settings/source-context';
import { useReadSnapshot } from '../../useReadSnapshot';
import { standaloneEntries } from '../shared/inventory';
import { ResourceScopeControls } from '../shared/ResourceScopeControls';
import { AvailabilityDetail } from '../shared/AvailabilityDetail';
import { PythonDetail, NameDialog } from './PythonDetail';
import { EnvironmentManager } from './Environment';

export type Request = (name: string, scope: SourceScope, action: PythonAction, signal?: AbortSignal) => Promise<PythonOutcome>;
export type Focus = { name: string; owner: SourceScope; create?: boolean; description?: string; tab?: string };
interface Props {
  visible: boolean;
  client: AppServerClient;
  host: ProductHostWorkspaces;
  authority: WorkspaceAuthority;
  associations: WorkspaceAssociations;
  initialWorkspace?: string;
  executionSession?: { id: string; cwd: string };
}

export default function PythonPage({ visible, client, host, authority, associations, initialWorkspace, executionSession }: Props) {
  const tx = useTranslation();
  const catalog = useSyncExternalStore(authority.subscribe, authority.getCatalog);
  const [refreshKey, restart] = useState(0);
  const error = useReadSnapshot<string>(
    (signal, publish) => {
      void authority
        .observe(signal)
        .then(() => publish(''))
        .catch(e => publish(String(e)));
    },
    [authority, refreshKey],
    visible,
  );
  const [id, pick] = useState(initialWorkspace);
  const workspaces = catalog?.workspaces ?? [];
  const workspace = workspaces.find(row => row.id === id);
  const [tab, setTab] = useState<'workspace' | 'global'>('workspace');
  const scope = tab === 'workspace' ? 'workspace' : 'user';
  const { actor: workspaceActor, transport } = useSettingsTarget(
    client,
    workspace ? workspaceSettingsTarget(workspace.id, workspace.displayName) : userSettingsTarget,
    host,
    visible && !!workspace,
  );
  const { actor: globalActor } = useSettingsTarget(client, userSettingsTarget, host, visible && tab === 'global');
  const actor = tab === 'global' ? globalActor : workspaceActor;
  const source = useSelector(actor, state => state.context.observation ?? state.context.staleObservation);
  const currentSource = useSelector(actor, state => state.context.observation);
  const workspaceSource = useSelector(workspaceActor, state => state.context.observation);
  const readError = useSelector(actor, state => state.context.readError);
  const workspaceError = useSelector(workspaceActor, state => state.context.readError);
  const [query, setQuery] = useState('');
  const [view, setView] = useState<CatalogView>('cards');
  const [filter, setFilter] = useState('all');
  const [focus, setFocus] = useState<Focus>();
  const [create, setCreate] = useState(false);
  const [manage, setManage] = useState(false);
  const title = tx('resources:python.title');
  const linked = useSyncExternalStore(associations.subscribe, associations.getSnapshot);
  const link = executionSession && linked.entries.get(executionSession.id);
  const sessionId =
    executionSession &&
    link &&
    clientCatalogWorkspace(link) === id &&
    link.cwd === executionSession.cwd &&
    linked.catalog?.authorityId === catalog?.authorityId &&
    sameEndpoint(linked.catalog?.endpoint, catalog?.endpoint)
      ? executionSession.id
      : undefined;
  const owner = JSON.stringify([
    transport.endpoint,
    transport.authorityRevision,
    catalog?.authorityId,
    id,
    workspace?.location,
    tab,
    sessionId,
  ]);
  const [previous, setPrevious] = useState(owner);
  const close = useCallback(() => {
    setFocus(undefined);
    setManage(false);
    setCreate(false);
  }, []);
  if (previous !== owner) {
    setPrevious(owner);
    close();
  }
  const refresh = () => {
    restart(value => value + 1);
    if (!workspace) return;
    workspaceActor.send({ type: 'REFRESH' });
    if (actor !== workspaceActor) actor.send({ type: 'REFRESH' });
  };
  const target = workspaceSource?.target;
  const binding = authority.capture();
  const current = () => {
    const live = client.getSnapshot();
    return (
      !!workspace &&
      !!binding?.current() &&
      (binding.currentWorkspace?.(workspace.id) ?? true) &&
      sameEndpoint(binding.scope.endpoint, live.endpoint) &&
      live.connection === 'connected' &&
      live.generation === transport.generation &&
      live.authorityRevision === transport.authorityRevision
    );
  };
  const disabled = !currentSource || target?.kind !== 'workspace' || !current() || !!readError || !!workspaceError;
  const request: Request = async (name, scope, action, signal) => {
    if (scope === 'session' || disabled || target?.kind !== 'workspace' || !current()) throw new Error(tx('resources:scope.unavailable'));
    const { result } = await client.request(
      { method: 'python/workbench', params: { target, scope, name, action, execution_session: sessionId } },
      'python_workbench',
      undefined,
      current,
      signal,
    );
    if (!current()) throw new Error(tx('resources:scope.unavailable'));
    if (result.kind === 'error') throw new Error(result.message);
    return result;
  };
  const config = configAuthoring(source, scope);
  const revision = config.state === 'structured' ? config.revision : undefined;
  const groups: SourceScope[] = tab === 'workspace' ? ['workspace', 'user'] : ['user'];
  const inventoryTarget = JSON.stringify([owner, transport.generation, target]);
  const listing = useReadSnapshot<Pick<Focus, 'name' | 'owner'>[] | string>(
    (signal, publish) => {
      const list = async () => {
        const entries = new Map<string, Pick<Focus, 'name' | 'owner'>>();
        for (const group of groups) {
          if (signal.aborted) return;
          const result = await request('', group, { kind: 'list' }, signal);
          if (result.kind !== 'names') throw new Error(tx('resources:scope.unavailable'));
          for (const name of result.names) if (!entries.has(name)) entries.set(name, { name, owner: group });
        }
        publish([...entries.values()]);
      };
      void list().catch(error => publish(String(error)));
    },
    [inventoryTarget, refreshKey],
    visible && !disabled && !focus,
  );
  const metadata = new Map(standaloneEntries(source, scope, 'managed_python').map(row => [row.name, row]));
  const entries = (Array.isArray(listing) ? listing : []).map(entry => {
    const row = metadata.get(entry.name);
    const match = row?.owner === entry.owner ? row : undefined;
    return { ...entry, path: match?.path ?? entry.name + '/server.py', diagnostics: match?.diagnostics ?? [], valid: match?.valid };
  });
  const feedback = readError || workspaceError || error || (typeof listing === 'string' ? listing : undefined);
  const back = <SettingsBackButton label={title} onClick={close} />;
  return (
    <section
      className={'primary-page ' + css.surface}
      aria-label={title}
      data-resource-module="python"
      data-lifecycle={feedback ? 'failed' : disabled || !listing ? 'loading' : 'ready'}
      hidden={!visible}
      inert={!visible}
    >
      <SettingsActorContext value={actor}>
        <SourceContext value={source}>
          {focus && source ? (
            <PythonDetail
              key={JSON.stringify([owner, focus])}
              focus={focus}
              active={visible}
              request={request}
              disabled={disabled}
              source={source}
              scope={scope}
              revision={revision}
              refresh={refresh}
              close={close}
            />
          ) : manage ? (
            <div className={css.library}>
              {back}
              {feedback ? (
                <CatalogAlert
                  action={
                    <Button variant="outline" onClick={refresh}>
                      {tx('resources:refresh')}
                    </Button>
                  }
                >
                  {feedback}
                </CatalogAlert>
              ) : !Array.isArray(listing) ? (
                <CatalogListSkeleton label={tx('resources:loading')} />
              ) : (
                <EnvironmentManager
                  key={inventoryTarget}
                  entries={listing}
                  request={request}
                  active={visible && !disabled}
                  open={setFocus}
                />
              )}
            </div>
          ) : (
            <div className={css.library}>
              <CatalogHeader
                title={title}
                query={query}
                onQuery={setQuery}
                onRefresh={refresh}
                refreshDisabled={transport.connection !== 'connected'}
              >
                <CatalogAction label={tx('resources:python.new')} disabled={disabled} onClick={() => setCreate(true)} />
                <Button
                  variant="outline"
                  size="icon"
                  aria-label={tx('resources:python.manage')}
                  title={tx('resources:python.manage')}
                  disabled={disabled || !entries.length}
                  onClick={() => setManage(true)}
                >
                  <HardDrive />
                </Button>
              </CatalogHeader>
              <div className={css.controls}>
                <ResourceScopeControls
                  requireWorkspace
                  tab={tab}
                  setTab={setTab}
                  workspaces={workspaces}
                  workspace={workspace}
                  pick={pick}
                />
                <div className={css.controlsRight}>
                  <EnumSelect
                    label={tx('resources:python.filter')}
                    value={filter}
                    onChange={setFilter}
                    options={(['all', 'enabled', 'disabled'] as const).map(value => ({ value, label: tx(`resources:python.${value}`) }))}
                  />
                  <CatalogViewSwitch view={view} onChange={setView} />
                </div>
              </div>
              {feedback && <CatalogAlert>{feedback}</CatalogAlert>}
              {!workspace ? (
                <p className={css.state}>{tx(workspaces.length ? 'resources:scope.required' : 'resources:python.noWorkspace')}</p>
              ) : !source || !Array.isArray(listing) ? (
                !feedback && <CatalogListSkeleton label={tx('resources:loading')} />
              ) : (
                <div role="tabpanel" aria-label={tx(`resources:scope.${tab}`)}>
                  {groups.map(group => {
                    const rows = entries.filter(entry => {
                      const policy = source.resolved?.agent?.tools?.sources?.['python:' + entry.name];
                      const enabled = !!policy && policy.exposure !== 'disabled';
                      return (
                        entry.owner === group &&
                        (filter === 'all' || enabled === (filter === 'enabled')) &&
                        (entry.name + ' ' + entry.path).toLowerCase().includes(query.trim().toLowerCase())
                      );
                    });
                    if (group !== scope && !rows.length) return null;
                    return (
                      <CatalogGroup
                        key={group}
                        label={tx(group === scope ? `resources:scope.${tab}` : 'resources:scope.inherited')}
                        count={rows.length}
                        view={view}
                        empty={tx('resources:python.empty')}
                      >
                        {rows.map(({ name, owner, path, valid, diagnostics }) => (
                          <CatalogItem
                            key={name}
                            name={name}
                            icon={<Braces className="size-5" />}
                            description={path}
                            diagnostic={diagnostics[0]}
                            onOpen={() => setFocus({ name, owner })}
                            disabled={disabled}
                            controls={
                              <>
                                <AvailabilityDetail
                                  family="managed_python"
                                  source={source}
                                  name={name}
                                  scope={scope}
                                  definitionOwner={owner}
                                  revision={revision}
                                  quick={{ open: false, close: () => {}, valid }}
                                />
                                <CardMenu
                                  label={tx('resources:python.more', { p0: name })}
                                  items={(['trial', 'environment', 'permissions', 'delete'] as const).map(id => ({
                                    id,
                                    label: tx(`resources:python.${id}`),
                                    danger: id === 'delete',
                                    disabled,
                                  }))}
                                  onSelect={tab => setFocus({ name, owner, tab })}
                                />
                              </>
                            }
                          />
                        ))}
                      </CatalogGroup>
                    );
                  })}
                </div>
              )}
              {create && (
                <NameDialog
                  close={() => setCreate(false)}
                  taken={entries.filter(row => row.owner === scope).map(row => row.name)}
                  submit={(name, description) => {
                    setCreate(false);
                    setFocus({ name, owner: scope, description, create: true });
                  }}
                />
              )}
            </div>
          )}
        </SourceContext>
      </SettingsActorContext>
    </section>
  );
}
