import type { SourceScope, SourceSettings, TransferOperation } from '../../../../../protocol/app-server/v108';
import { useTranslation } from '../../../locale/react';
import { catalogCss } from '../../../presentation/catalog/catalogCss';
import { CardMenu } from '../../../presentation/catalog/CardMenu';
import type { CatalogView } from '../../../presentation/catalog/CatalogControls';
import { transferActions } from '../shared/ResourceTransfer';
import { IconEditOutline16, IconAgentPresetOutline16 } from '../../../presentation/primitives/icons';
import { Button } from '@/components/ui/button';
import { profileLabel } from '../../../bindings/agent-profiles';
import { CapabilitySummary } from './Capabilities';
import { CatalogItem, CatalogGroup, CatalogPanel } from '../../../presentation/catalog/CatalogItem';
import { standaloneEntries } from '../shared/inventory';

export function SubagentList({ source, scope, query, group, view, onOpen, onTransfer, transferDisabled, canOverride, onOverride }: {
  canOverride?: (name: string) => boolean; onOverride?: (name: string) => void;
  group?: string; view: CatalogView; transferDisabled?: boolean;
  onTransfer?: (scope: SourceScope, name: string, revision: string, operation: TransferOperation) => void;
  source: SourceSettings; scope: SourceScope; query: string; onOpen: (name: string) => void;
}) {
  const tx = useTranslation();
  const documents = new Map(source.agents.map(agent => [`${agent.scope}:${agent.name}`, agent.source]));
  const needle = query.trim().toLocaleLowerCase();
  const entries = standaloneEntries(source, scope, 'agent', 'owned').map(entry => {
    const document = documents.get(`${entry.owner}:${entry.name}`);
    return { ...entry, document, profile: document?.authored };
  }).filter(({ name, profile }) => `${name} ${profile?.description ?? ''} ${profile?.name ?? ''}`.toLocaleLowerCase().includes(needle));
  const description = (entry: typeof entries[number]) => entry.valid === false ? tx('resources:subagents.invalid-definition')
    : entry.profile?.description?.trim() || tx('resources:subagents.no-description');
  const builtins = group ? [] : source.builtin_agents.filter(({ name, profile }) =>
    [name, profile.name, profile.description].join(' ').toLocaleLowerCase().includes(needle));
  const menu = (entry: typeof entries[number]) => {
    const authored = entry.document;
    return <CardMenu label={tx('resources:card.actions', { p0: entry.name })}
      items={[{ id: 'edit', label: tx(group ? 'settings:catalog.edit-original' : 'resources:card.edit'), icon: <IconEditOutline16 /> },
        ...(canOverride?.(entry.name) ? [{ id: 'override', label: tx('resources:card.override'), icon: <IconEditOutline16 /> }] : []),
        ...(onTransfer ? transferActions(tx, scope, !!transferDisabled || !authored?.authored) : [])]}
      onSelect={action => {
        if (action === 'edit') onOpen(entry.name);
        else if (action === 'override') onOverride?.(entry.name);
        else if (authored) onTransfer?.(scope, entry.name, authored.revision, action === 'copy-scope' ? 'copy' : 'move');
      }} />;
  };
  if (!entries.length && !builtins.length && (needle || group)) return group ? null : <p className={catalogCss.state}>{tx('resources:no-results')}</p>;
  const reserved = (name: string) => source.builtin_agents.some(builtin => builtin.name === name);
  const routes = source.prospective_resources?.agents.explore?.routes.native;
  const searchUnavailable = routes && !['read', 'grep', 'find', 'ls'].some(id =>
    routes[id]?.direct === 'allowed' || routes[id]?.script === 'allowed');
  return <>
    {(!needle || entries.length > 0) && <CatalogGroup label={group ?? tx('resources:subagents.installed')} count={entries.length} view={view}
      empty={null}>
      {entries.map(entry => <CatalogItem key={entry.name} name={entry.profile?.name || entry.name}
        subtitle={entry.profile?.name ? entry.name : entry.shadowed ? tx('settings:catalog.overrides', { p0: entry.shadowed }) : undefined}
        icon={<IconAgentPresetOutline16 size={18} />} description={description(entry)}
        diagnostic={entry.document?.diagnostic ?? entry.diagnostics[0]}
        onOpen={reserved(entry.name) ? undefined : () => onOpen(entry.name)}
        controls={reserved(entry.name) ? undefined : entry.valid === false
          ? <Button size="sm" variant="outline" onClick={() => onOpen(entry.name)}>{tx('resources:subagents.repair')}</Button>
          : menu(entry)} />)}
    </CatalogGroup>}
    {builtins.length > 0 && <CatalogGroup label={tx('resources:subagents.builtin')} count={builtins.length} view={view} empty={null}>
      {builtins.map(({ name, profile }) => <CatalogItem key={name} name={profileLabel(name, tx)}
        subtitle={tx(name === 'explore' ? 'resources:subagents.read-only' : 'resources:subagents.default')}
        icon={<IconAgentPresetOutline16 size={18} />} description={profile.description}
        diagnostic={name === 'explore' && searchUnavailable ? tx('resources:subagents.no-search') : undefined}
        disclosure={{ label: profileLabel(name, tx), content: <CatalogPanel>
          <div className="grid gap-3 text-sm">
            <code>{name}</code>
            <span>{profile.description}</span>
            <span className="whitespace-pre-wrap">{profile.instructions}</span>
            <span className="text-muted-foreground">{tx('resources:subagents.inherit-model')} · <CapabilitySummary value={profile.capabilities}/></span>
          </div>
        </CatalogPanel> }} />)}
    </CatalogGroup>}
  </>;
}
