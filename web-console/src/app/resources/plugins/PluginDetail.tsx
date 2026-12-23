import { Choice } from '../../settings/primitives/aria';
import { toggleSource } from '../shared/sourcePolicy';
import { packageActivation } from '../../../../../protocol/app-server/plugin-activation';
import { useMemo, useRef, useState, type ReactNode } from 'react';
import { BookOpenIcon, BotIcon, ChevronRightIcon, MoreHorizontalIcon, WebhookIcon, WorkflowIcon, WrenchIcon } from 'lucide-react';
import type { AppServerClient } from '../../../client/app-server';
import { HookReview } from '../HooksPage';
import type { MethodResult, PluginComponent, PluginDiagnostic, PluginInventoryEntry, PluginInventoryPage, PluginSourceId, ResourcePermissionSet } from '../../../../../protocol/app-server/v104';
import { useTranslation } from '../../../locale/react';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Switch } from '@/components/ui/switch';
import { CatalogItem, CatalogPanel } from '../../../presentation/catalog/CatalogItem';
import { BundledIcon } from '../../../presentation/primitives/BundledIcon';
import { IconPluginPinwheelOutline16 } from '../../../presentation/primitives/icons';
import { catalogCss } from '../../../presentation/catalog/catalogCss';
import { Menu } from '../../../presentation/primitives/Menu';
import { Modal } from '../../../presentation/primitives/Modal';
import { SettingsBackButton, SettingsPageShell } from '../../../presentation/settings/SettingsPageShell';
import { ResourcePermissionFields } from '../../settings/forms/ResourcePermissionFields';
import { useCatalogRead } from '../../tool-catalog';
import type { CatalogScope } from '../../../client/tool-catalog';
import { CatalogIcon } from '../../../presentation/catalog/CatalogIcon';
import { SourcePolicyFields } from '../shared/SourcePolicyFields';
import type { PluginSourceMutation } from '../../../../shared/workspaces/host';

type ConfigEdit = Extract<PluginSourceMutation, { kind: 'config' }>['mutation'];
type Edit = (mutation: ConfigEdit, followUp?: ConfigEdit) => Promise<boolean>;
type Mcp = Extract<PluginComponent, { kind: 'mcp' }>;
type Tool = Extract<PluginComponent, { kind: 'tool' }>;
const actionRow = 'flex flex-wrap items-center gap-2';
const bordered = 'min-w-0 wrap-anywhere rounded-xl border border-border bg-card p-3.5';

export function PluginFacts({ entry, scope, saving }: {
  entry: PluginInventoryEntry; scope: 'user' | 'workspace' | 'session'; saving?: boolean;
}) {
  const tx = useTranslation();
  const origin = (entry.effective_ref ?? entry.installation)?.source.scope ?? entry.owner;
  const relationship = entry.authored?.root?.enabled === false ? tx('resources:plugins.explicit-disable') : entry.relationship === 'disabled'
    ? (entry.owner === scope || entry.authored?.disabled_resources?.includes('package')) && tx('resources:plugins.explicit-disable')
    : tx(`resources:plugins.relationship-${entry.relationship}`);
  const invalid = entry.relationship === 'invalid';
  return <div className={actionRow}>
    {saving && <span role="status">{tx('settings:catalog.saving')}</span>}
    <span className={catalogCss.muted}>{tx(entry.desired_enabled ? 'resources:plugins.enabled' : 'resources:plugins.disabled')}</span>
    {scope === 'session' && origin && <Badge variant="outline" size="sm">{tx(`resources:plugins.origin-${origin}`)}</Badge>}
    {relationship && (scope !== 'user' || entry.relationship !== 'owned') &&
      <span className={invalid ? 'text-destructive-foreground' : catalogCss.muted}>{relationship}</span>}
    {!invalid && entry.diagnostics.some(item => item.severity === 'error') &&
      <Badge variant="error" size="sm">{tx('resources:plugins.component-errors')}</Badge>}
  </div>;
}

export function PluginDiagnostics({ diagnostics }: { diagnostics: readonly PluginDiagnostic[] }) {
  const tx = useTranslation();
  if (!diagnostics.length) return null;
  return <section className={bordered}>
    <h3 className="m-0 text-sm font-semibold text-foreground">{tx('resources:plugins.diagnostics')}</h3>
    <ul className="mt-2 mb-0 ps-5 flex flex-col gap-1 text-[13px] text-foreground">{diagnostics.map((item, index) => <li key={index}>
      <span className="font-medium">{tx(`resources:plugins.severity-${item.severity}`)}</span>{' · '}
      {item.relative_location && <><code className="font-mono text-xs text-muted-foreground">{item.relative_location}</code>{' · '}</>}{item.message}
    </li>)}</ul>
  </section>;
}

export function PluginIcon({ entry }: { entry: PluginInventoryEntry }) {
  const icon = entry.metadata?.icon;
  const fallback = <IconPluginPinwheelOutline16 />;
  return icon ? <BundledIcon name={icon} size={22} fallback={fallback} /> : fallback;
}

type Actions = {
  entry: PluginInventoryEntry; page: PluginInventoryPage; details?: PluginInventoryPage['data']; enabled: boolean; scope: 'user' | 'workspace';
  saving?: boolean; canActivate: boolean; activate: (mutation: Extract<ConfigEdit, { unit: 'plugin_package' }>) => void;
  scopeLabel: string; edit: Edit; refresh: (force: boolean) => void; remove: () => Promise<boolean>; open?: () => void;
  global: (binding: string) => void;
};

export function PluginActions({ canActivate, activate, entry, page, details, enabled, scope, scopeLabel, edit, refresh, remove, open, global }: Actions) {
  const tx = useTranslation();

  const [menu, setMenu] = useState(false);
  const [removing, setRemoving] = useState(false);
  const [removePending, setRemovePending] = useState(false);
  const [removeError, setRemoveError] = useState(false);
  const more = useRef<HTMLButtonElement>(null);
  const canEdit = enabled && !!page.document_revision;
  const canRemove = enabled && !!page.directory_revision && !!entry.installation_revision;
  const canRefresh = enabled && !!entry.refresh_revision;
  const title = entry.metadata?.name ?? entry.binding;
  const globalSource = scope === 'workspace' && (entry.effective_ref?.source.scope === 'user'
    ? entry.effective_ref.source.binding : entry.shadowed_scopes.includes('user') || entry.owner === 'user' ? entry.binding : undefined);
  const items = [
    ...(open ? [{ id: 'open', label: tx('resources:plugins.details') }] : []),
    { id: 'version', label: tx('resources:plugins.check-version'), disabled: !canRefresh },
    { id: 'force', label: tx('resources:plugins.force-reload'), disabled: !canRefresh },
    ...(scope === 'workspace' && entry.authored ? [{ id: 'restore', label: tx('resources:plugins.restore-global'), disabled: !canEdit }] : []),
    ...(globalSource ? [{ id: 'global', label: tx('resources:plugins.manage-global') }] : []),
    ...(entry.installation_revision ? [{ id: 'remove', danger: true, label: tx('resources:plugins.remove'), disabled: !canRemove }] : []),
  ];
  const userReference = details?.find(row => row.kind === 'reference' && row.item.source.scope === 'user');
  const relativeSource = ({ scope, binding }: PluginSourceId) => ({ scope, binding });
  const inheritedSource = scope === 'workspace' && entry.effective_ref?.source.scope === 'user'
    ? relativeSource(entry.effective_ref.source) : undefined;
  const globalBinding = entry.global_binding ?? (userReference?.kind === 'reference' ? userReference.item.source.binding : undefined);
  const reference = entry.authored?.reference ?? inheritedSource ?? (scope === 'workspace' && !entry.installation && globalBinding
    ? { binding: globalBinding, scope: 'user' as const } : undefined);
  const toggleReference = entry.desired_enabled
    ? entry.authored?.reference ?? inheritedSource
    : reference;
  const canToggle = (entry.desired_enabled || entry.relationship !== 'invalid') && canActivate && !!page.document_revision && (entry.desired_enabled || !!entry.installation || !!reference || !!entry.authored?.disabled_resources?.includes('package'));
  const toggleLabel = tx(entry.desired_enabled ? scope === 'workspace' ? 'resources:plugins.disable-workspace' : 'resources:plugins.disable-global'
    : scope === 'workspace' ? 'resources:plugins.enable-workspace' : 'resources:plugins.enable-global');
  return <>
    <Switch aria-label={open ? `${toggleLabel} · ${title}` : toggleLabel} disabled={!canToggle} checked={entry.desired_enabled}
      onCheckedChange={checked => activate({ unit: 'plugin_package', binding: entry.binding,
        authored: packageActivation(entry, checked, toggleReference) })} />
    <Menu open={menu} autoFocus items={items} onClose={() => setMenu(false)} onSelect={action => {
      setMenu(false);
      if (action === 'open') open?.();
      else if (action === 'version' && canRefresh) refresh(false);
      else if (action === 'force' && canRefresh) refresh(true);
      else if (action === 'restore' && canEdit) void edit({ unit: 'plugin_package', binding: entry.binding, authored: null });
      else if (action === 'global' && globalSource) global(globalSource);
      else if (action === 'remove' && canRemove) { setRemoveError(false); setRemoving(true); }
    }} anchor={<Button ref={more} variant="ghost" size="icon-sm" disabled={!enabled} aria-label={tx('resources:plugins.more')} aria-expanded={menu} aria-haspopup="menu"
      onClick={() => setMenu(value => !value)}><MoreHorizontalIcon className="size-3.5" aria-hidden="true" /></Button>} />
    {removing && <Modal open onClose={() => { if (!removePending) setRemoving(false); }} title={tx('resources:plugins.remove')}
      closeLabel={tx('resources:close')} description={tx('resources:plugins.remove-description', { p0: title, p1: scopeLabel })}
      finalFocus={() => more.current ?? false} footer={<div className="flex items-center gap-2">
        <Button data-modal-autofocus variant="outline" size="sm" disabled={removePending} onClick={() => setRemoving(false)}>{tx('resources:cancel')}</Button>
        <Button variant="destructive" size="sm" disabled={!canRemove || removePending} onClick={async () => {
          setRemovePending(true);
          if (!await remove()) { setRemoveError(true); setRemovePending(false); }
        }}>{tx('resources:plugins.remove')}</Button>
      </div>}>{removeError && <p role="alert" className="m-0 px-6 text-xs text-destructive-foreground">{tx('resources:plugins.write-failed')}</p>}</Modal>}
  </>;
}

function Group({ label, count, children }: { label: string; count: number; children: ReactNode }) {
  if (!count) return null;
  return <section className="min-w-0">
    <h2 className="m-0 mb-1 flex items-center gap-2 border-b border-border pb-2 text-base font-semibold">{label}
      <span className={catalogCss.muted}>{count}</span>
    </h2>
    <ul className={catalogCss.list}>{children}</ul>
  </section>;
}

export function PluginDetail({ client, executionSession, actions, back, toolCatalog, children }: {
  client: AppServerClient; executionSession?: string; actions: Actions; back: () => void; toolCatalog?: CatalogScope; children: ReactNode;
}) {
  const tx = useTranslation();
  const { entry, page, details, enabled, scope, edit, saving } = actions;
  const title = entry.metadata?.name ?? entry.binding;
  const canEdit = enabled && !!page.document_revision && entry.desired_enabled && !!entry.effective_ref;
  const inherited = scope === 'workspace' && entry.relationship === 'inherited';
  const local = new Set(entry.authored?.disabled_resources);
  const disabled = new Set(inherited ? [...entry.disabled_resources ?? [], ...local] : entry.authored?.disabled_resources ?? entry.disabled_resources);
  const lockedByGlobal = (key: string) => inherited && disabled.has(key) && !local.has(key);
  const setResource = (key: string, checked: boolean, followUp?: ConfigEdit) => {
    const next = new Set(inherited ? local : disabled);
    if (checked) next.delete(key);
    else next.add(key);
    if (inherited) {
      void edit({ unit: 'plugin_package', binding: entry.binding,
        authored: next.size || entry.authored?.root ? { ...entry.authored, disabled_resources: [...next].sort() } : null }, followUp);
      return;
    }
    const source = entry.effective_ref?.source;
    const reference = entry.authored?.reference ?? (source && source.scope !== scope
      ? { scope: source.scope, binding: source.binding } : undefined);
    void edit({ unit: 'plugin_package', binding: entry.binding,
      authored: { ...entry.authored, enabled: true, reference, disabled_resources: [...next].sort() } }, followUp);
  };
  const components = details?.flatMap(row => row.kind === 'component' ? [row.item] : []) ?? [];
  const diagnostics = details?.flatMap(row => row.kind === 'diagnostic' ? [row.item] : []) ?? entry.diagnostics;
  const skills = components.filter(row => row.kind === 'skill');
  const servers = components.filter(row => row.kind === 'mcp');
  const tools = components.filter(row => row.kind === 'tool');
  const resources = components.filter(row => row.kind === 'resource');
  return <SettingsPageShell breadcrumb={<SettingsBackButton label={tx('resources:plugins.title')} onClick={back} />}
    title={<span className="flex items-center gap-3"><span className={catalogCss.fileTile}><PluginIcon entry={entry} /></span>
      {title} <span aria-hidden="true" className={catalogCss.muted}>{entry.metadata?.version}</span></span>}
    description={entry.metadata?.description} toolbar={<PluginActions {...actions} />} footer={null}>
    <div className="grid min-w-0 gap-6 wrap-anywhere">
      <div className="grid gap-2">
        {children}
        <PluginFacts entry={entry} scope={scope} saving={saving} />
      </div>
      {(servers.length > 0 || resources.some(item => item.resource === 'workflow')) &&
        <Choice label={tx('resources:mcp.access-mode')} disabled={!canEdit}
          value={entry.root?.code_mode ? 'code_mode' : 'direct'}
          options={[[ 'direct', tx('resources:subagents.grants.on') ], ['code_mode', tx('resources:source-policy.only-code')]]}
          onChange={mode => void edit({ unit: 'plugin_package', binding: entry.binding,
            authored: { ...entry.authored, root: { enabled: true, code_mode: mode === 'code_mode' } } })} />}
      <Group label={tx('resources:skills.title')} count={skills.length}>
        {skills.map(skill => {
          const key = `skill:${skill.raw_name}`;
          const exact = page.skill_selection_mode === 'exact';
          const checked = !disabled.has(key) && skill.selected === true;
          const change = (value: boolean) => {
            const membership = { unit: 'plugin_skill_selected' as const, name: skill.name, selected: value };
            if (exact && !disabled.has(key)) void edit(membership);
            else setResource(key, value, exact && value && !skill.selected ? membership : undefined);
          };
          const locked = !canEdit || lockedByGlobal(key) || skill.selected == null;
          return <CatalogItem key={key} disabled={locked} onOpen={() => change(!checked)} name={skill.raw_name} icon={<BookOpenIcon />} description={skill.description}
            controls={<Switch aria-label={skill.name} checked={checked} disabled={locked} onCheckedChange={change} />} />;
        })}
      </Group>
      <Group label={tx('resources:mcp.title')} count={servers.length}>
        {servers.map(server => <PluginMcp key={server.id} entry={entry} server={server} tools={tools.filter(tool => tool.id === server.id)}
          setResource={setResource} excluded={disabled.has(`mcp:${server.raw_server}`)} scope={scope} enabled={canEdit && !lockedByGlobal(`mcp:${server.raw_server}`) && server.selection_mode != null} edit={edit} toolCatalog={toolCatalog} />)}
      </Group>
      {([['agent', BotIcon], ['workflow', WorkflowIcon], ['hook', WebhookIcon]] as const).map(([kind, Icon]) => {
        const items = resources.filter(row => row.resource === kind);
        return <Group label={tx(`resources:plugins.${kind}`)} count={items.length} key={kind}>
          {items.map(row => {
            const key = `${kind}:${row.name}`;
            return <CatalogItem key={key} name={row.name}
              disclosure={row.hook_preview ? { label: row.name, content: <CatalogPanel><HookReview rule={row.hook_preview} /></CatalogPanel> } : undefined}
              description={row.hook_preview ? tx(`resources:hooks.${row.hook_preview.phase}`) : row.description} icon={<Icon />}
              controls={<>
                {kind === 'hook' && page.target.kind === 'workspace' && entry.owner === 'workspace' && !row.disabled_by_package && !disabled.has(key) &&
                  <HookAuthorization key={JSON.stringify([page.target.directory, executionSession, entry.effective_ref])} client={client} directory={page.target.directory} session={executionSession} id={row.identity} enabled={canEdit} />}
                <Switch aria-label={row.name} checked={!row.disabled_by_package && !disabled.has(key)} disabled={!canEdit || lockedByGlobal(key) || row.disabled_by_package}
                onCheckedChange={value => setResource(key, value)} /></>} />;
          })}
        </Group>;
      })}
      <PluginDiagnostics diagnostics={diagnostics.filter(item => item.code !== 'disabled')} />
    </div>
  </SettingsPageShell>;
}

function PluginMcp({ entry, server, tools, scope, enabled, edit, toolCatalog, excluded, setResource }: {
  excluded: boolean; setResource: (key: string, checked: boolean, followUp?: ConfigEdit) => void;
  entry: PluginInventoryEntry; server: Mcp; tools: Tool[]; scope: 'user' | 'workspace'; enabled: boolean; edit: Edit;
  toolCatalog?: CatalogScope;
}) {
  const tx = useTranslation();
  const owner = server.provenance.reference.source.scope;
  const catalog = useMemo(() => server.probe_revision && (owner === 'user' || owner === 'workspace')
    ? toolCatalog?.source(server.id, owner) : undefined, [toolCatalog, owner, server.id, server.probe_revision]);
  const listing = useCatalogRead(catalog);
  const selection = server.selection?.selection;
  const policy = entry.authored?.mcp?.[server.raw_server];
  const knownNames = [...new Set([
    ...tools.map(tool => tool.raw_tool), ...(Array.isArray(selection) ? selection : []),
    ...Object.keys(server.selection?.tool_exposure ?? {}), ...Object.keys(policy?.tools ?? {}),
  ])];
  const permissions = (name?: string) => <PluginPermissions key={JSON.stringify(name ? policy?.tools?.[name] : policy?.permissions)}
    enabled={enabled && entry.authored?.enabled === true} value={name ? policy?.tools?.[name]?.permissions : policy?.permissions}
    save={permissions => edit({ unit: 'plugin_mcp_policy', binding: entry.binding, raw_server: server.raw_server, raw_tool: name, permissions })} />;
  const selected = server.selection && server.selection.exposure !== 'disabled';
  return <CatalogItem name={server.raw_server} description={tx(`resources:plugins.transport-${server.transport}`)}
    icon={<CatalogIcon icons={listing.status === 'ready' ? listing.value.server?.icons : undefined} fallback={<WrenchIcon />} />}
    diagnostic={server.preparation_diagnostic ?? undefined}
    controls={<Switch aria-label={server.raw_server} checked={!excluded && !!selected} disabled={!enabled}
      onCheckedChange={checked => {
        const activate = checked && !selected ? {
          unit: 'source_tools' as const, id: server.id,
          authored: toggleSource(server.selection ?? { selection: 'all', exposure: 'disabled' }, true),
        } : undefined;
        if (excluded || !checked) setResource(`mcp:${server.raw_server}`, checked, activate);
        else if (activate) void edit(activate);
      }} />}
    disclosure={{ label: server.raw_server, content: <CatalogPanel><div className="grid gap-3">
    <p className={catalogCss.muted}><span>{tx(`resources:plugins.preparation-${server.preparation}`)}</span> · {tx(`resources:plugins.${server.runs_on === 'server' ? 'server' : 'execution-client'}`)}</p>
    {permissions()}
    <SourcePolicyFields name={server.id} agent={tx('resources:source-policy.root')} value={server.selection ?? undefined}
      disabled={!enabled} change={authored => void edit({ unit: 'source_tools', id: server.id, authored })}
      tools={knownNames.map(name => ({ name }))}
      catalog={catalog}
      toolDetails={listed => [...new Set([...knownNames, ...listed.map(tool => tool.name)])].map(name => <div key={name}
        className="rounded-lg border border-border/70 bg-background/60 p-3 grid gap-2">
        <span className="flex items-center gap-2 font-mono text-xs font-medium text-foreground"><CatalogIcon icons={listed.find(tool => tool.name === name)?.icons} size={14} />{name}</span>
        {permissions(name)}
      </div>)} />
    {server.selection && <div>
      <Button type="button" size="sm" variant="outline" disabled={!enabled}
        onClick={() => void edit({ unit: 'source_tools', id: server.id, authored: null })}>
        {tx(scope === 'workspace' ? 'resources:source-policy.inherit' : 'resources:source-policy.remove')}
      </Button>
    </div>}
    </div></CatalogPanel> }} />;
}

function PluginPermissions({ enabled, value, save }: {
  enabled: boolean; value?: ResourcePermissionSet | null;
  save: (permissions: ResourcePermissionSet | null) => Promise<boolean>;
}) {
  const tx = useTranslation();
  const [draft, setDraft] = useState(value);
  return <details className="group">
    <summary className="flex w-fit items-center gap-1.5 rounded-md py-0.5 text-xs font-medium text-muted-foreground cursor-pointer list-none [&::-webkit-details-marker]:hidden hover:text-foreground outline-none focus-visible:ring-2 focus-visible:ring-ring">
      <ChevronRightIcon className="size-3.5 transition-transform group-open:rotate-90" aria-hidden="true" />
      {tx('resources:mcp.permissions')}
    </summary>
    <fieldset disabled={!enabled} className="grid gap-2.5 m-0 border-0 p-0 pt-2 min-w-0">
      <ResourcePermissionFields value={draft} change={setDraft} />
      <div className={actionRow}>
        <Button variant="outline" size="sm" disabled={JSON.stringify(draft) === JSON.stringify(value)} onClick={() => void save(draft ?? null)}>{tx('resources:mcp.save-rules')}</Button>
        <Button variant="outline" size="sm" disabled={!value} onClick={() => void save(null)}>{tx('resources:plugins.restore-permissions')}</Button>
      </div>
    </fieldset>
    {!enabled && <p className="m-0 mt-1.5 text-xs text-muted-foreground">{tx('resources:plugins.permissions-local')}</p>}
  </details>;
}


function HookAuthorization({ client, directory, session, id, enabled }: {
  client: AppServerClient; directory: string; session?: string; id: string; enabled: boolean;
}) {
  const tx = useTranslation();
  const [preview, setPreview] = useState<Extract<MethodResult, { type: 'hook_detail' }>>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(false);
  const [allowed, setAllowed] = useState(false);
  const params = { target: { kind: 'workspace' as const, directory }, execution_session: session, id };
  async function review() {
    setBusy(true);
    setError(false);
    try {
      const result = await client.request({ method: 'hooks/read', params }, 'hook_detail');
      if (result.rule.id !== id) throw new Error();
      setPreview(result);
    } catch { setError(true); }
    finally { setBusy(false); }
  }
  async function allow() {
    if (!preview?.grant) return;
    setBusy(true);
    try {
      await client.request({ method: 'hooks/write', params: {
        ...params, expected_revision: preview.revision, action: { kind: 'authorize', grant: preview.grant },
      } }, 'hook_written');
      setAllowed(true);
    } catch { setError(true); }
    finally { setBusy(false); setPreview(undefined); }
  }
  return <>
    <Button size="sm" variant="ghost" disabled={!enabled || busy} onClick={() => void review()}>
      {tx(allowed ? 'resources:plugins.authorized' : 'resources:hooks.review')}
    </Button>
    {error && <span role="alert" className="text-xs text-destructive-foreground">{tx('resources:hooks.failed')}</span>}
    {preview && <Modal open title={tx('resources:hooks.authorize')} closeLabel={tx('resources:close')}
      onClose={() => { if (!busy) setPreview(undefined); }}
      footer={<Button disabled={busy || !enabled || !preview.grant} onClick={() => void allow()}>{tx('resources:hooks.allow')}</Button>}>
      <div className="grid gap-3 wrap-anywhere">
        <code>{directory}</code>
        <HookReview rule={preview.rule} />
        {!preview.grant && <p role="alert">{tx(preview.rule.handler.type === 'command' ? 'resources:hooks.noGrant' : 'resources:hooks.noContract')}</p>}
      </div>
    </Modal>}
  </>;
}
