import { useState, type ReactNode } from 'react';
import { CableIcon, MoreHorizontalIcon, SlidersHorizontalIcon, PlusIcon, ShieldIcon } from 'lucide-react';
import type { ResourceDefinition, SourceScope, SourceSettings, TransferOperation } from '../../../../../protocol/app-server/v97';
import { useTranslation } from '../../../locale/react';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { CatalogAlert } from '../../../presentation/catalog/CatalogFeedback';
import { CardMenu } from '../../../presentation/catalog/CardMenu';
import { transferActions } from '../shared/ResourceTransfer';
import { Menu } from '../../../presentation/primitives/Menu';
import { IconDownloadOutline16, IconEditOutline16 } from '../../../presentation/primitives/icons';
import { resourceCapability } from '../../settings/capability';
import type { CatalogView } from '../../../presentation/catalog/CatalogControls';
import { documentAuthoring } from '../../settings/projection';
import { extensionEntries, type ExtensionEntry } from '../shared/inventory';
import { AvailabilityDetail, type QuickPolicy } from '../shared/AvailabilityDetail';
import type { McpCatalog } from '../../tool-catalog';
import { CatalogItem, CatalogGroup } from '../../../presentation/catalog/CatalogItem';
import type { McpFocus, PluginFocus } from '../types';
import { PluginProvenanceLink } from '../plugins/PluginProvenanceLink';
import type { ProbeState } from './useMcpProbes';
import { McpStatusIcon } from './McpStatusIcon';
import { McpEditor } from './McpEditor';
import { McpServerDetail } from './McpServerDetail';
import { useNavigationGuard } from '../../settings/forms/guard';
import { PageTransactionFooter } from '../../settings/forms/bridge';
import { SettingsBackButton, SettingsPageShell } from '../../../presentation/settings/SettingsPageShell';
import { settingsContentCss } from '../../../presentation/settings/settingsContentCss';
import { mcpCss } from './mcpCss';

export function McpActions({ disabled, onFocus }: { disabled: boolean; onFocus: (focus: McpFocus) => void }) {
  const tx = useTranslation();
  const [menu, setMenu] = useState(false);
  return <div className={mcpCss.actions}>
    <Button variant="default" disabled={disabled} onClick={() => onFocus({kind:'mcp'})}
      aria-label={`＋ ${tx('settings:mcp.new')}`}>
      <PlusIcon className="size-3.5" aria-hidden="true" />
      <span>{tx('settings:mcp.new')}</span>
    </Button>
    <Menu open={menu} onClose={() => setMenu(false)} autoFocus
      items={[{id:'import', label:tx('settings:mcp.import'), icon:<IconDownloadOutline16 />}]}
      onSelect={() => { setMenu(false); onFocus({kind:'mcp',mode:'json'}); }}
      anchor={<Button variant="outline" size="icon-sm" disabled={disabled} aria-label={tx('settings:mcp.more')}
        aria-haspopup="menu" aria-expanded={menu} onClick={() => setMenu(open => !open)}><MoreHorizontalIcon className="size-4" aria-hidden="true" /></Button>} />
  </div>;
}

export function McpDetail({ source, scope, revision, focus, scopeControl, bodyDisabled = false, onCreated, onClose, mcpCatalog, listingAuthority, listingAvailable, openPlugin }: {
  source: SourceSettings; scope: SourceScope; revision?: string; focus: McpFocus;
  scopeControl: ReactNode; bodyDisabled?: boolean; onCreated: (name: string) => void; onClose: () => void;
  mcpCatalog: McpCatalog; listingAuthority: string; listingAvailable: boolean; openPlugin?: (focus: PluginFocus) => void;
}) {
  const tx = useTranslation();
  const guard = useNavigationGuard();
  const entry = extensionEntries(source, scope, 'mcp', 'owned').find(entry => entry.name === focus.name);
  return <SettingsPageShell title={focus.name} className={`${settingsContentCss.settings} ${settingsContentCss.page}`} data-mcp-page=""
    bodyDisabled={bodyDisabled}
    breadcrumb={<SettingsBackButton label={tx('settings:mcp.back')} onClick={() => guard.guard(onClose)} />}
    toolbar={<Badge variant="outline" size="sm">{scopeControl}</Badge>} footer={entry?.plugin ? null : <PageTransactionFooter cancelAlwaysEnabled={!focus.name} />}>
    {entry?.diagnostics.map((message, index) => <p role="alert" className={mcpCss.error} key={index}>{message}</p>)}
    <div className={mcpCss.page}>
      {entry?.plugin ? <><PluginProvenanceLink provenance={entry.plugin} open={openPlugin} />
        <AvailabilityDetail source={source} scope={scope} revision={revision} family="mcp" name={entry.name}
          mcpCatalog={listingAvailable ? mcpCatalog : undefined} definitionOwner={entry.owner} />
      </> : focus.name ? <McpServerDetail key={`${scope}:${focus.name}`} source={source} scope={scope} revision={revision}
        focus={{ ...focus, name: focus.name }} onClose={onClose}
        mcpCatalog={mcpCatalog} listingAuthority={listingAuthority} listingAvailable={listingAvailable} />
        : <McpEditor key={`${scope}:${focus.name ?? ''}:${focus.mode ?? 'form'}`} source={source} scope={scope} focus={focus}
          onCreated={onCreated} close={onClose} />}
    </div>
  </SettingsPageShell>;
}

export function McpPage({ source, workspaceDocument, scope, revision, onFocus, query, view, group, probeStates = {}, testConnection, probeAvailable = false, onTransfer, transferDisabled, workspaceAvailability, canOverride, onOverride, pluginDefinitions, loadPlugins, openPlugin, mcpCatalog, listingAuthority }: {
  probeStates?: Record<string, ProbeState>;
  testConnection?: (id: string) => void; probeAvailable?: boolean;
  source?: SourceSettings; workspaceDocument?: SourceSettings['user_mcp']; scope: SourceScope; revision?: string;
  onFocus?: (focus: McpFocus) => void; query: string; view: CatalogView; group?: string;
  onTransfer?: (scope: SourceScope, name: string, revision: string, operation: TransferOperation) => void;
  canOverride?: (name: string) => boolean; onOverride?: (name: string) => void;
  workspaceAvailability?: (name: string, valid?: boolean, quick?: QuickPolicy) => ReactNode;
  transferDisabled?: boolean; pluginDefinitions?: readonly ResourceDefinition[]; loadPlugins?: () => void;
  openPlugin?: (focus: PluginFocus) => void;
  mcpCatalog?: McpCatalog; listingAuthority?: string;
}) {
  const tx = useTranslation();
  const [policyName, setPolicyName] = useState<string>();
  const sourceDocument = source && (scope === 'user' ? source.user_mcp : source.workspace_mcp);
  const viewDocument = workspaceDocument ?? sourceDocument;
  const document = documentAuthoring(viewDocument);
  const entries: readonly ExtensionEntry[] = workspaceDocument
    ? [...Object.keys(workspaceDocument.authored ?? {}).map<ExtensionEntry>(name => ({
      family: 'mcp', name, path: workspaceDocument.path, owner: 'workspace',
      relationship: 'authored', diagnostics: [], capability: resourceCapability('mcp'),
    })), ...(pluginDefinitions ?? []).map<ExtensionEntry>(definition => ({
      family: 'mcp', name: definition.name, path: definition.location.path, owner: definition.location.scope,
      relationship: definition.location.scope === 'workspace' ? 'authored' : 'inherited',
      diagnostics: [], capability: resourceCapability('mcp'), plugin: definition.plugin, valid: definition.valid,
    }))]
    : extensionEntries(source, scope, 'mcp', 'owned');
  const needle = query.trim().toLocaleLowerCase();
  const matches = entries.map(entry => {
    const config = viewDocument?.authored?.[entry.name]?.definition;
    const endpoint = config?.url ?? (config?.command ? [config.command, ...config.args ?? []].map(arg => !arg || /\s/.test(arg) ? JSON.stringify(arg) : arg).join(' ') : '');
    const description = config?.description?.trim() || endpoint || entry.plugin?.binding || '';
    return {...entry, description, endpoint};
  }).filter(entry => `${entry.name} ${entry.description} ${entry.endpoint} ${entry.path}`.toLocaleLowerCase().includes(needle));
  const renderCard = (entry: typeof matches[number]) => {
    const quick = { open: policyName === entry.name, close: () => setPolicyName(undefined), valid: entry.valid };
    const details = workspaceAvailability?.(entry.name, entry.valid, quick) ?? (source && revision && <AvailabilityDetail
      quick={quick} key={JSON.stringify([listingAuthority, viewDocument?.revision])} family="mcp" name={entry.name} definitionOwner={entry.owner}
      source={source} scope={scope} revision={revision}
      mcpCatalog={entry.valid === false ? undefined : mcpCatalog} />);
    return <CatalogItem key={entry.name}
      name={entry.name} label={tx('settings:extension-detail.mcp-value',{p0:entry.name})} icon={<McpStatusIcon entry={entry} probe={probeStates[entry.name]} scope={scope} mcpCatalog={mcpCatalog} />}
      description={entry.description} diagnostic={entry.diagnostics[0]} onOpen={!entry.plugin && onFocus ? () => onFocus({kind:'mcp', name:entry.name}) : undefined}
      controls={<>
        {details}
        {(onFocus || (testConnection && probeAvailable) || entry.plugin) && <CardMenu label={tx('resources:card.actions', { p0: entry.name })}
          items={[
            ...(!entry.plugin && onFocus ? [
              { id: 'edit', label: tx('workflows:library.edit'), icon: <IconEditOutline16 /> },
              { id: 'permissions', label: tx('resources:mcp.permissions'), icon: <ShieldIcon /> },
            ] : []),
            ...(details ? [{ id: 'availability', label: tx('resources:mcp.availability'), icon: <SlidersHorizontalIcon /> }] : []),
            ...(entry.plugin ? [{ id: 'plugin', label: tx('resources:plugins.manage', { p0: entry.plugin.binding }), disabled: !openPlugin }]
              : [
                ...(testConnection && probeAvailable ? [{ id: 'probe', label: tx('settings:mcp.test-connection'), icon: <CableIcon />,
                  disabled: entry.valid === false || probeStates[entry.name] === 'checking' }] : []),
                ...(canOverride?.(entry.name) ? [{ id: 'override', label: tx('resources:card.override'), icon: <IconEditOutline16 /> }] : []),
                ...(onTransfer ? transferActions(tx, scope, !!transferDisabled || document.state !== 'structured' || !Object.hasOwn(document.document, entry.name)) : []),
              ]),
          ]}
          onSelect={action => {
            if (action === 'edit' || action === 'permissions') onFocus?.({ kind: 'mcp', name: entry.name, mode: action === 'edit' ? 'connection' : 'permissions' });
            else if (action === 'availability') setPolicyName(entry.name);
            else if (action === 'plugin' && entry.plugin) {
              const source = entry.plugin.reference.source;
              openPlugin?.({ scope: source.scope, binding: source.binding, source });
            } else if (action === 'probe') testConnection?.(entry.name);
            else if (action === 'override') onOverride?.(entry.name);
            else if (document.state === 'structured') onTransfer?.(scope, entry.name, document.revision, action === 'copy-scope' ? 'copy' : 'move');
          }} />}
      </>} />;
  };

  if (group && needle && !matches.length) return null;
  return <div data-mcp-page="">
    {loadPlugins && <Button type="button" size="sm" variant="outline" onClick={loadPlugins}>{tx('resources:plugins.mcp-more')}</Button>}
    {document.state !== 'structured' && <CatalogAlert>{document.state === 'malformed' ? document.diagnostic : tx('settings:source.not-loaded')}</CatalogAlert>}
    <CatalogGroup label={group ?? tx('settings:mcp.installed')} count={matches.length} view={view}
      empty={<><p className="m-0">{tx(needle ? 'settings:catalog.no-results' : 'settings:mcp.empty')}</p><p className="m-0">{tx(needle ? 'settings:catalog.no-results-description' : 'settings:mcp.empty-help')}</p></>}>
      {matches.map(renderCard)}
    </CatalogGroup>
  </div>;
}
