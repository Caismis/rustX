import { useId, useRef, useState, type ReactNode } from 'react';
import { ChevronRightIcon, MoreHorizontalIcon } from 'lucide-react';
import type { PluginComponent, PluginDiagnostic, PluginInventoryEntry, PluginInventoryPage, PluginSourceId, McpProbeResult, ResourcePermissionSet } from '../../../../../protocol/app-server/v88';
import { useTranslation } from '../../../locale/react';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Checkbox } from '@/components/ui/checkbox';
import { Input } from '@/components/ui/input';
import { catalogCss } from '../../../presentation/catalog/catalogCss';
import { Menu } from '../../../presentation/primitives/Menu';
import { Modal } from '../../../presentation/primitives/Modal';
import { SettingsBackButton, SettingsPageShell } from '../../../presentation/settings/SettingsPageShell';
import { ResourcePermissionFields } from '../../settings/forms/ResourcePermissionFields';
import type { PluginMcpCatalog, PluginSourceMutation } from '../../../../shared/workspaces/host';

type ConfigEdit = Extract<PluginSourceMutation, { kind: 'config' }>['mutation'];
type Edit = (mutation: ConfigEdit) => Promise<boolean>;
type Mcp = Extract<PluginComponent, { kind: 'mcp' }>;
type Tool = Extract<PluginComponent, { kind: 'tool' }>;
const actionRow = 'flex flex-wrap items-center gap-2';
const bordered = 'min-w-0 wrap-anywhere rounded-xl border border-border bg-card p-3.5';
export const pluginBadge = 'rounded-md bg-muted px-2 py-0.5 text-xs font-medium text-muted-foreground wrap-anywhere';

export function PluginFacts({ entry, scope }: { entry: PluginInventoryEntry; scope: 'user' | 'workspace' | 'session' }) {
  const tx = useTranslation();
  const origin = (entry.effective_ref ?? entry.installation)?.source.scope ?? entry.owner;
  return <div className={actionRow}>
    <Badge variant={entry.desired_enabled ? 'success' : 'secondary'} size="sm">{tx(entry.desired_enabled ? 'resources:plugins.enabled' : 'resources:plugins.disabled')}</Badge>
    {origin && <Badge variant="outline" size="sm">{tx(`resources:plugins.origin-${origin}`)}</Badge>}
    {entry.relationship === 'disabled' && entry.owner === scope
      ? <Badge variant="secondary" size="sm">{tx('resources:plugins.explicit-disable')}</Badge>
      : entry.relationship !== 'disabled' && <Badge variant={entry.relationship === 'invalid' ? 'error' : 'outline'} size="sm">{tx(`resources:plugins.relationship-${entry.relationship}`)}</Badge>}
    {entry.diagnostics.some(item => item.severity === 'error') && entry.relationship !== 'invalid'
      && <Badge variant="error" size="sm">{tx('resources:plugins.component-errors')}</Badge>}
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

export function PluginDetail({ entry, page, details, enabled, scope, scopeLabel, edit, refresh, remove, back, global, loadTools, children }: {
  entry: PluginInventoryEntry; page: PluginInventoryPage; details?: PluginInventoryPage['data']; enabled: boolean; scope: 'user' | 'workspace';
  scopeLabel: string; edit: Edit; refresh: (force: boolean) => void; remove: () => Promise<boolean>; back: () => void;
  global: (binding: string) => void; loadTools: (query: PluginMcpCatalog) => Promise<McpProbeResult>; children?: ReactNode;
}) {
  const tx = useTranslation();
  const skillIds = useId();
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
    { id: 'force', label: tx('resources:plugins.force-reload'), disabled: !canRefresh },
    ...(scope === 'workspace' && entry.authored ? [{ id: 'restore', label: tx('resources:plugins.restore-global'), disabled: !canEdit }] : []),
    ...(globalSource ? [{ id: 'global', label: tx('resources:plugins.manage-global') }] : []),
    ...(entry.installation_revision ? [{ id: 'remove', label: tx('resources:plugins.remove'), disabled: !canRemove }] : []),
  ];
  const userReference = details?.find(row => row.kind === 'reference' && row.item.source.scope === 'user');
  const relativeSource = ({ scope, binding }: PluginSourceId) => ({ scope, binding });
  const inheritedSource = scope === 'workspace' && entry.effective_ref?.source.scope === 'user'
    ? relativeSource(entry.effective_ref.source) : undefined;
  const reference = entry.authored?.reference ?? inheritedSource ?? (scope === 'workspace' && !entry.installation
    && userReference?.kind === 'reference' ? relativeSource(userReference.item.source) : undefined);
  const toggleReference = entry.desired_enabled
    ? entry.authored?.reference ?? (entry.installation || inheritedSource?.binding !== entry.binding ? inheritedSource : undefined)
    : reference;
  const canToggle = canEdit && (entry.desired_enabled || !!entry.installation || !!reference);
  const components = details?.flatMap(row => row.kind === 'component' ? [row.item] : []) ?? [];
  const diagnostics = details?.flatMap(row => row.kind === 'diagnostic' ? [row.item] : []) ?? entry.diagnostics;
  const skills = components.filter(row => row.kind === 'skill');
  const servers = components.filter(row => row.kind === 'mcp');
  const tools = components.filter(row => row.kind === 'tool');
  return <SettingsPageShell title={title} breadcrumb={<SettingsBackButton label={tx('resources:plugins.title')} current={title} onClick={back} />}
    toolbar={<Badge variant="outline" size="sm">{scopeLabel}</Badge>} footer={null}>
    <div className="grid gap-4 min-w-0 wrap-anywhere">
      {children}
      <div className={`${bordered} flex flex-col gap-2`}>
        <p className="m-0 text-xs font-mono text-muted-foreground">{entry.binding}{' · '}{entry.metadata?.version ?? tx('resources:plugins.unversioned')}</p>
        {entry.metadata?.description && <p className="m-0 text-sm text-foreground">{entry.metadata.description}</p>}
        <PluginFacts entry={entry} scope={scope} />
      </div>
      <div className={actionRow}>
        <Button variant="default" size="coss-sm" disabled={!canToggle} onClick={() => void edit({ unit: 'plugin_package', binding: entry.binding,
          authored: { ...entry.authored, enabled: !entry.desired_enabled,
            ...(toggleReference ? { reference: toggleReference } : {}) } })}>
          {tx(entry.desired_enabled ? scope === 'workspace' ? 'resources:plugins.disable-workspace' : 'resources:plugins.disable-global'
            : scope === 'workspace' ? 'resources:plugins.enable-workspace' : 'resources:plugins.enable-global')}
        </Button>
        <Button variant="outline" size="coss-sm" disabled={!canRefresh} onClick={() => refresh(false)}>{tx('resources:plugins.check-version')}</Button>
        <Menu open={menu} autoFocus items={items} onClose={() => setMenu(false)} onSelect={action => {
          setMenu(false);
          if (action === 'force' && canRefresh) refresh(true);
          else if (action === 'restore' && canEdit) void edit({ unit: 'plugin_package', binding: entry.binding, authored: null });
          else if (action === 'global' && globalSource) global(globalSource);
          else if (action === 'remove' && canRemove) { setRemoveError(false); setRemoving(true); }
        }} anchor={<Button ref={more} variant="outline" size="coss-sm" aria-expanded={menu} aria-haspopup="menu"
          onClick={() => setMenu(value => !value)}><MoreHorizontalIcon className="size-3.5" aria-hidden="true" /><span>{tx('resources:plugins.more')}</span></Button>} />
      </div>
      {details && <>
        <section className="grid gap-2.5">
          <h3 className="m-0 text-sm font-semibold text-foreground">{tx('resources:skills.title')}</h3>
          {!skills.length && <p className="m-0 text-[13px] text-muted-foreground">{tx('resources:plugins.no-skills')}</p>}
          {skills.map(skill => <div className={bordered} key={skill.name}>
            <div className="flex gap-2.5 items-center">
              {/* htmlFor+id keeps the visible name a real label: clicking it toggles the checkbox, like the pre-refactor labelled input. */}
              <Checkbox id={`${skillIds}-skill-${skill.name}`} checked={skill.selected === true}
                disabled={!canEdit || skill.selected == null || (skill.selected && page.skill_selection_mode !== 'exact')}
                onCheckedChange={checked => void edit({ unit: 'plugin_skill_selected', name: skill.name, selected: checked })} />
              <label htmlFor={`${skillIds}-skill-${skill.name}`} className="text-sm font-medium text-foreground">{skill.name}</label>
            </div>
            <p className="mb-0 mt-1.5 text-xs text-muted-foreground">{tx(skill.selected == null ? 'resources:plugins.selection-unknown' : skill.selected ? 'resources:plugins.selected' : 'resources:plugins.unselected')}</p>
          </div>)}
          {!!skills.length && page.skill_selection_mode !== 'exact' && page.skill_selection_mode != null
            && <p className={catalogCss.muted}>{tx('resources:plugins.skill-all')}</p>}
        </section>
        <section className="grid gap-2.5">
          <h3 className="m-0 text-sm font-semibold text-foreground">{tx('resources:mcp.title')}</h3>
          <p className={catalogCss.muted}>{tx('resources:plugins.transport-help')}</p>
          {!servers.length && <p className="m-0 text-[13px] text-muted-foreground">{tx('resources:plugins.no-mcp')}</p>}
          {servers.map(server => <PluginMcp key={server.id} entry={entry} server={server} tools={tools.filter(tool => tool.id === server.id)}
            enabled={canEdit && server.selection_mode != null} edit={edit} loadTools={loadTools} />)}
        </section>
      </>}
      <PluginDiagnostics diagnostics={diagnostics} />
    </div>
    {removing && <Modal open onClose={() => { if (!removePending) setRemoving(false); }} title={tx('resources:plugins.remove')}
      closeLabel={tx('resources:close')} description={tx('resources:plugins.remove-description', { p0: title, p1: scopeLabel })}
      finalFocus={() => more.current ?? false} footer={<div data-coss-surface="" className="flex items-center gap-2">
        <Button data-modal-autofocus variant="outline" size="coss-sm" disabled={removePending} onClick={() => setRemoving(false)}>{tx('resources:cancel')}</Button>
        <Button variant="destructive" size="coss-sm" disabled={!canRemove || removePending} onClick={async () => {
          setRemovePending(true);
          if (!await remove()) { setRemoveError(true); setRemovePending(false); }
        }}>{tx('resources:plugins.remove')}</Button>
      </div>}>{removeError && <p role="alert" className="m-0 px-6 text-xs text-destructive-foreground">{tx('resources:plugins.write-failed')}</p>}</Modal>}
  </SettingsPageShell>;
}

function PluginMcp({ entry, server, tools, enabled, edit, loadTools }: {
  entry: PluginInventoryEntry; server: Mcp; tools: Tool[]; enabled: boolean; edit: Edit;
  loadTools: (query: PluginMcpCatalog) => Promise<McpProbeResult>;
}) {
  const tx = useTranslation();
  const toolIds = useId();
  const [loaded, setLoaded] = useState<{ revision: string; names: string[] }>();
  const [loading, setLoading] = useState(false);
  const [catalogError, setCatalogError] = useState<string>();
  const [rawName, setRawName] = useState('');
  const exact = Array.isArray(server.selection) ? server.selection : [];
  const catalog = loaded?.revision === server.probe_revision ? loaded?.names ?? [] : [];
  const names = [...new Set([...tools.map(tool => tool.raw_tool), ...exact, ...catalog])];
  const selected = (name: string) => server.selection_mode === 'all' || exact.includes(name);
  const setTool = (name: string, selected: boolean) => edit({ unit: 'plugin_tool_selection', id: server.id, edit: { kind: 'tool', raw_tool: name, selected } });
  const policy = entry.authored?.mcp?.[server.raw_server];
  const permissions = (name?: string) => <PluginPermissions key={JSON.stringify(name ? policy?.tools?.[name] : policy?.permissions)}
    enabled={enabled && !!entry.authored} value={name ? policy?.tools?.[name]?.permissions : policy?.permissions}
    save={permissions => edit({ unit: 'plugin_mcp_policy', binding: entry.binding, raw_server: server.raw_server, raw_tool: name, permissions })} />;
  return <section className={`${bordered} grid gap-2.5`}>
    <h4 className="m-0 text-sm font-semibold text-foreground">{server.raw_server}</h4>
    <div className="text-xs text-muted-foreground"><code className="font-mono text-foreground">{server.id}</code>{' · '}{tx(`resources:plugins.transport-${server.transport}`)}{' · '}{tx(`resources:plugins.${server.runs_on === 'server' ? 'server' : 'execution-client'}`)}</div>
    <div className={actionRow}>
      <Badge variant="outline" size="sm">{tx(`resources:plugins.preparation-${server.preparation}`)}</Badge>
      <Badge variant="secondary" size="sm">{tx(`resources:plugins.selection-${server.selection_mode ?? 'unknown'}`)}</Badge>
    </div>
    {server.preparation_diagnostic && <p className="m-0 text-xs text-warning-foreground">{server.preparation_diagnostic}</p>}
    <div className={actionRow}>
      {(['all', 'none', 'inherit'] as const).map(kind => <Button key={kind} size="coss-sm" variant="outline" disabled={!enabled}
        onClick={() => void edit({ unit: 'plugin_tool_selection', id: server.id, edit: { kind } })}>{tx(`resources:plugins.tools-${kind}`)}</Button>)}
      <Button size="coss-sm" variant="outline" disabled={!enabled || loading || !server.probe_revision} onClick={async () => {
        if (!server.probe_revision || loading) return;
        const revision = server.probe_revision;
        setLoading(true);
        setCatalogError(undefined);
        try {
          const result = await loadTools({ id: server.id, expected_revision: revision, kind: 'tools' });
          if (result.page) setLoaded({ revision, names: result.page.tools.map(tool => tool.name) });
          else setCatalogError(tx('resources:plugins.catalog-unavailable'));
        } catch (cause) { setCatalogError(String(cause)); }
        finally { setLoading(false); }
      }}>{tx('resources:plugins.load-tools')}</Button>
    </div>
    {catalogError && <p className="m-0 text-xs text-destructive-foreground" role="alert">{catalogError}</p>}
    {permissions()}
    {names.map(name => <div className="rounded-lg border border-border/70 bg-background/60 p-3 grid gap-2" key={name}>
      <div className="flex gap-2.5 items-center">
        {/* htmlFor+id keeps the visible tool name a real label: clicking it toggles the checkbox. */}
        <Checkbox id={`${toolIds}-tool-${name}`} checked={selected(name)} disabled={!enabled || server.selection_mode === 'all'}
          onCheckedChange={checked => void setTool(name, checked)} />
        <label htmlFor={`${toolIds}-tool-${name}`} className="font-mono text-xs font-medium text-foreground">{name}</label>
      </div>
      {permissions(name)}
    </div>)}
    {server.selection_mode !== 'all' && <form className="flex flex-wrap items-end gap-2" onSubmit={async event => {
      event.preventDefault();
      if (enabled && rawName.trim() && await setTool(rawName.trim(), true)) setRawName('');
    }}>
      <label className="grid gap-1.5 flex-1 min-w-[180px] text-xs font-medium text-foreground">{tx('resources:plugins.raw-tool')}
        <Input size="sm" value={rawName} disabled={!enabled} onChange={event => setRawName(event.target.value)} />
      </label>
      <Button type="submit" size="coss-sm" variant="outline" disabled={!enabled || !rawName.trim()}>{tx('resources:plugins.select-tool')}</Button>
    </form>}
  </section>;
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
        <Button variant="outline" size="coss-sm" disabled={JSON.stringify(draft) === JSON.stringify(value)} onClick={() => void save(draft ?? null)}>{tx('resources:mcp.save-rules')}</Button>
        <Button variant="outline" size="coss-sm" disabled={!value} onClick={() => void save(null)}>{tx('resources:plugins.restore-permissions')}</Button>
      </div>
    </fieldset>
    {!enabled && <p className="m-0 mt-1.5 text-xs text-muted-foreground">{tx('resources:plugins.permissions-local')}</p>}
  </details>;
}
