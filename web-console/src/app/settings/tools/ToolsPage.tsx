import { useLayoutEffect, useRef, useState } from 'react';
import type {
  ExecutionPermissionMode as ApprovalMode, RuntimeLayer, SourceMutation, SourcePolicyDocument, SourceScope, SourceSettings, ToolSelectionDocument,
} from '../../../../../protocol/app-server/v104';
import { Button } from '@/components/ui/button';
import { useTranslation } from '../../../locale/react';
import { automatic, dependencies, matches, ModeField, NativeFields, nativeMatches, previewRoute, RoutePreview, type Mode } from './ToolFields';
import type { AppServerClient } from '../../../client/app-server';
import { InstanceTools } from './InstanceTools';
import { EffectiveTools } from './EffectiveTools';
import { PageTransactionFooter, UnitForm, UnitShell, useUnitEditing } from '../forms/bridge';
import { TextField } from '../forms/controls';
import { SourcePolicyFields } from '../../resources/shared/SourcePolicyFields';
import { extensionEntries } from '../../resources/shared/inventory';
import { toolSourceId } from '../capability';
import { Choice, ConfirmAction, Search } from '../primitives/aria';
import { reachableIdentities } from '../projection';
import { SettingsPageShell, SettingsGroup } from '../../../presentation/settings/SettingsPageShell';
import { PageScopeToolbar, PageRefreshButton } from '../ScopeToolbar';
import { WorkspaceFollowGlobal } from '../WorkspaceFollowGlobal';
import { settingsContentCss } from '../../../presentation/settings/settingsContentCss';

type PolicyProps = { source: SourceSettings; document: RuntimeLayer; scope: SourceScope; revision: string; focus?: string; openSubagents?: () => void };

export function ToolsPage({ client, openExtensions, bodyDisabled = false, ...props }: PolicyProps & {
  bodyDisabled?: boolean; client?: AppServerClient; openExtensions?: () => void;
}) {
  const tx = useTranslation();
  const { source, scope, document, focus } = props;
  const tools = document.agent?.tools;
  const [query, setQuery] = useState('');
  const workspaceRemovals: SourceMutation[] = scope === 'workspace' ? [
    ...(document.approval_mode != null ? [{ kind: 'config', mutation: { unit: 'approval', authored: null } } as const] : []),
    ...(tools?.mode != null ? [{ kind: 'config', mutation: { unit: 'mode', authored: null } } as const] : []),
    ...(tools?.native != null ? [{ kind: 'config', mutation: { unit: 'native_tools', authored: null } } as const] : []),
    ...Object.keys(tools?.sources ?? {}).map(id => ({ kind: 'config', mutation: { unit: 'source_tools', id, authored: null } } as const)),
  ] : [];
  useLayoutEffect(() => {
    if (focus && !bodyDisabled) window.document.getElementById(`tool-${focus}`)?.focus();
  }, [focus, bodyDisabled]);
  return <SettingsPageShell className={`${settingsContentCss.settings} ${settingsContentCss.page}`}
    title={tx('settings:tools-page.tools-amp-permissions')} bodyDisabled={bodyDisabled}
    toolbar={<><PageScopeToolbar /><PageRefreshButton /></>} footer={<PageTransactionFooter />}>
    {openExtensions && focus && <Button type="button" size="sm" variant="ghost" onClick={openExtensions}>{tx('settings:extension-detail.extensions')}</Button>}
    <div className="py-1"><Search label={tx('settings:tools-page.search')} placeholder={tx('settings:tools-page.search')} value={query} onChange={setQuery} /></div>
    <WorkspaceFollowGlobal scope={scope} hasOverrides={workspaceRemovals.length > 0} authoredRemovals={workspaceRemovals} units={['approval', 'mode', 'native_tools', 'source_tools']}>
      <Policy {...props} query={query} clear={() => setQuery('')} />
    </WorkspaceFollowGlobal>
    <EffectiveTools inspection={source.prospective_resources?.main} mode={source.prospective_approval_mode} />
    {client && <InstanceTools client={client} directory={source.target.kind === 'workspace' ? source.target.directory : undefined} />}
  </SettingsPageShell>;
}

function Policy({ source, document, scope, revision, query, clear, focus, openSubagents }: PolicyProps & { query: string; clear: () => void }) {
  const tx = useTranslation();
  const [name, setName] = useState('');
  const [added, setAdded] = useState<string[]>([]);
  const tools = document.agent?.tools;
  const global = scope === 'workspace' ? source.user.authored?.agent?.tools : undefined;
  const inspection = source.prospective_resources?.main;
  const saved = tools?.mode ?? global?.mode ?? 'hybrid';
  const mode = useUnitEditing<Mode>({ authored: tools?.mode ?? undefined, blank: saved, revision,
    mutation: authored => ({ kind: 'config', mutation: { unit: 'mode', authored } }) });
  const definitions = new Map((['mcp', 'managed_python'] as const).flatMap(family =>
    extensionEntries(source, scope, family).map(entry => [toolSourceId(family, entry.name), entry] as const)));
  const ids = [...new Set([...reachableIdentities(scope, tools?.sources, source.resolved?.agent?.tools?.sources), ...definitions.keys(), ...added])];
  const sources = ids.filter(id => {
    const policy = tools?.sources?.[id] ?? global?.sources?.[id];
    return matches(query, id, id.startsWith('python:') ? tx('settings:extensions.managed-python') : 'MCP',
      ...Object.keys(inspection?.routes.sources[id]?.tools ?? {}), ...Object.keys(policy?.tool_exposure ?? {}),
      ...(Array.isArray(policy?.selection) ? policy.selection : []));
  });
  const auto = dependencies.filter(key => matches(query, key, tx(`settings:owner.${key}`), ...automatic[key]));
  const native = nativeMatches(query, tx);
  const go = (id: string) => {
    clear();
    requestAnimationFrame(() => window.document.getElementById(id)?.focus());
  };
  return <>
    <SettingsGroup title={tx('settings:tools-page.mode')}>
      <div id="tool-mode" tabIndex={-1}>
        <UnitShell unit={mode} title={tx('settings:tools-page.mode')} legendHidden removable>
          <ModeField hideLabel value={mode.displayed} change={mode.edit} />
          {saved !== mode.displayed && <p role="status" className="text-xs">{tx('settings:tools-page.preview')}</p>}
        </UnitShell>
      </div>
    </SettingsGroup>
    {!native.length && !auto.length && !sources.length && <p role="status">{tx('settings:tools-page.empty')}</p>}
    <div hidden={!native.length}>
      <UnitForm<NonNullable<ToolSelectionDocument['native']>> title={tx('settings:extension-detail.native-tools')} legendHidden removable={false}
        authored={tools?.native ?? undefined} inherited={() => undefined} blank={{}} revision={revision}
        mutation={authored => ({ kind: 'config', mutation: { unit: 'native_tools', authored: authored && Object.keys(authored).length ? authored : null } })}>
        {(value, change) => <NativeFields value={value} change={change} scope={scope} inherited={global?.native ?? {}} query={query}
          mode={mode.displayed} saved={saved} authored={tools?.native ?? undefined} focus={focus} inspection={inspection} />}
      </UnitForm>
    </div>
    <div hidden={!!query && !sources.length} id="tool-sources" tabIndex={-1}>
      <SettingsGroup title={tx('settings:tools-page.tool-sources')}>
        {ids.map(id => {
          const entry = definitions.get(id);
          const status = inspection?.routes.sources[id]?.status;
          return <div key={id} id={`tool-${id}`} tabIndex={-1} hidden={!sources.includes(id)}>
            <SourceEditor id={id} scope={scope} members={Object.keys(inspection?.routes.sources[id]?.tools ?? {})} revision={revision} mode={mode.displayed} saved={saved} authored={tools?.sources?.[id]} inherited={global?.sources?.[id]} />
            <p className="text-xs text-muted-foreground">{entry && tx(entry.owner === 'user' ? 'resources:scope.global' : 'resources:scope.workspace')} {entry?.preparation === 'unavailable' ? tx('resources:plugins.relationship-unavailable') : entry?.preparation === 'unprepared' && status !== 'disabled' ? tx('settings:route.pending') : status && tx(`settings:route.${status}`)} {entry?.diagnostics[0]}</p>
          </div>;
        })}
        {!query && <div className="flex flex-wrap items-end gap-2 py-2">
          <TextField label={tx('settings:tools-page.source-identity')} value={name} change={setName} />
          <Button type="button" size="sm" variant="outline" disabled={!name.trim()} onClick={() => {
            const id = `python:${name.trim()}`;
            setAdded(current => [...current, id]); setName(''); go(`tool-${id}`);
          }}>{tx('settings:tools-page.add-source-selection')}</Button>
        </div>}
      </SettingsGroup>
    </div>
    {!!auto.length && <SettingsGroup title={tx('settings:tools-page.derived')}>
      {auto.map(key => <div key={key} className="grid min-w-0 gap-1 py-2 text-xs [overflow-wrap:anywhere]">
        <strong className="text-sm font-medium">{tx(`settings:owner.${key}`)}</strong>
        <span>{tx(`settings:tools-page.${key}-help`)}</span>
        <code>{automatic[key].join(', ')}</code>
        {(key === 'jobs' || key === 'agents') && <span className="text-muted-foreground">{tx(mode.displayed === 'direct' ? 'settings:tools-page.auto-direct' : 'settings:tools-page.auto-script')}</span>}
        {key === 'agents' && inspection?.agents.length ? <code>{inspection.agents.join(', ')}</code> : null}
        {key === 'agents' && openSubagents && <Button type="button" size="sm" variant="ghost" className="justify-self-start" onClick={openSubagents}>{tx('resources:subagents.nav')}</Button>}
        {key !== 'agents' && <Button type="button" variant="ghost" size="sm" className="justify-self-start" onClick={() => go(key === 'jobs' ? 'tool-bash' : key === 'code_mode' ? 'tool-mode' : 'tool-sources')}>
          {key === 'jobs' ? tx('settings:tools-page.bash') : tx(key === 'code_mode' ? 'settings:tools-page.mode' : 'settings:tools-page.tool-sources')}
        </Button>}
      </div>)}
    </SettingsGroup>}
    <SettingsGroup title={tx('settings:tools-page.approval-mode')}>
      <UnitForm<ApprovalMode> title={tx('settings:tools-page.approval-mode')} legendHidden authored={document.approval_mode ?? undefined}
        blank="plan" revision={revision} mutation={authored => ({ kind: 'config', mutation: { unit: 'approval', authored } })}>
        {(value, change) => <Choice hideLabel label={tx('settings:tools-page.approval-mode')} value={value}
          options={[['plan', tx('settings:copy.plan')], ['automatic', tx('settings:copy.automatic')], ['full_access', tx('settings:copy.full-access')]]} onChange={change} />}
      </UnitForm>
    </SettingsGroup>
  </>;
}

function memberExposure(policy: SourcePolicyDocument | undefined, name: string) {
  if (!policy || policy.exposure === 'disabled' || (policy.selection !== 'all' && !policy.selection.includes(name))) return 'disabled';
  return policy.tool_exposure?.[name] ?? policy.exposure;
}

function SourceEditor({ id, scope, members, revision, mode, saved, authored, inherited }: {
  id: string; scope: SourceScope; members: string[]; revision: string; mode: Mode; saved: Mode; authored?: SourcePolicyDocument; inherited?: SourcePolicyDocument;
}) {
  const tx = useTranslation();
  const settle = useRef<HTMLDivElement>(null);
  return <UnitForm<SourcePolicyDocument | null> title={id} revision={revision} authored={authored} blank={null} inherited={() => undefined} removable={false}
    mutation={authored => ({ kind: 'config', mutation: { unit: 'source_tools', id, authored } })}>
    {(value, change) => {
      const original = authored ?? inherited;
      const policy = value ?? inherited;
      const overrides = new Set([...Object.keys(original?.tool_exposure ?? {}), ...Object.keys(policy?.tool_exposure ?? {})]);
      const reset = tx('settings:tools-page.reset', { name: id, value: tx(`resources:source-policy.${inherited?.exposure ?? 'disabled'}`) });
      return <div className="grid gap-2" ref={settle} tabIndex={-1}>
        <span className="text-xs text-muted-foreground">{value ? tx(scope === 'workspace' ? 'resources:scope.workspace' : 'resources:scope.global')
          : inherited ? tx('resources:source-policy.inherits') : tx('settings:copy.native-default')}</span>
        <SourcePolicyFields tools={members.map(name => ({ name }))} name={id} agent={tx('resources:source-policy.root')} value={policy} change={change} />
        <RoutePreview mode={mode} before={previewRoute(saved, original?.exposure ?? 'disabled')} exposure={policy?.exposure ?? 'disabled'} />
        {[...overrides].map(name => <RoutePreview key={name} name={name} mode={mode}
          before={previewRoute(saved, memberExposure(original, name))} exposure={memberExposure(policy, name)} />)}
        {value && <ConfirmAction label={reset} triggerText={tx('settings:tools-page.reset-action')} title={reset} description={tx('settings:tools-page.reset-help')}
          confirm={tx('settings:tools-page.reset-action')} tone="restore" settle={settle} onConfirm={() => change(null)} />}
      </div>;
    }}
  </UnitForm>;
}
