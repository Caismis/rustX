import type { ReactNode } from 'react';
import type { SourceScope, SourceSettings, TransferOperation } from '../../../../../protocol/app-server/v105';
import { useTranslation } from '../../../locale/react';
import { catalogCss } from '../../../presentation/catalog/catalogCss';
import { CardMenu } from '../../../presentation/catalog/CardMenu';
import type { CatalogView } from '../../../presentation/catalog/CatalogControls';
import { transferActions } from '../shared/ResourceTransfer';
import { IconEditOutline16 } from '../../../presentation/primitives/icons';
import { ResourceAvailability } from '../shared/ResourceAvailability';
import { CatalogItem, CatalogGroup } from '../../../presentation/catalog/CatalogItem';
import { standaloneEntries } from '../shared/inventory';
import { AgentIcon } from './AgentIcon';

export function SubagentList({ source, scope, revision, query, group, view, onOpen, onTransfer, transferDisabled, workspaceAvailability, canOverride, onOverride }: {
  canOverride?: (name: string) => boolean; onOverride?: (name: string) => void;
  workspaceAvailability?: (name: string, valid?: boolean) => ReactNode;
  group?: string; view: CatalogView; transferDisabled?: boolean;
  onTransfer?: (scope: SourceScope, name: string, revision: string, operation: TransferOperation) => void;
  source: SourceSettings; scope: SourceScope; revision?: string; query: string; onOpen: (name: string) => void;
}) {
  const tx = useTranslation();
  const documents = new Map(source.agents.map(agent => [`${agent.scope}:${agent.name}`, agent.source]));
  const needle = query.trim().toLocaleLowerCase();
  const entries = standaloneEntries(source, scope, 'agent', 'owned').map(entry => {
    const document = documents.get(`${entry.owner}:${entry.name}`);
    return { ...entry, document, profile: document?.authored };
  }).filter(({ name, profile }) => `${name} ${profile?.description ?? ''} ${profile?.model?.model ?? ''}`.toLocaleLowerCase().includes(needle));
  const description = (entry: typeof entries[number]) => entry.valid === false ? tx('resources:subagents.invalid-definition')
    : entry.profile?.description?.trim() || tx('resources:subagents.no-description');
  const availability = (entry: typeof entries[number]) => group ? workspaceAvailability?.(entry.name, entry.valid) : (revision && <ResourceAvailability family="agent" source={source}
    scope={scope} name={entry.name} valid={entry.valid} revision={revision} />);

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
  if (!entries.length && (needle || !group)) return group ? null : <p className={catalogCss.state}>{tx(needle ? 'resources:no-results' : 'resources:empty')}</p>;
  const title = group ?? tx(scope === 'user' ? 'resources:scope.global' : 'resources:scope.workspace');
  return <CatalogGroup label={title} count={entries.length} view={view}
    empty={<p role="status">{tx('resources:empty')}</p>}>
    {entries.map(entry => <CatalogItem key={entry.name} name={entry.name}
      subtitle={entry.shadowed ? tx('settings:catalog.overrides', { p0: entry.shadowed }) : undefined}
      icon={<AgentIcon size={18} icon={entry.profile?.icon} />} description={description(entry)} diagnostic={entry.diagnostics[0] ?? entry.document?.diagnostic ?? undefined}
      onOpen={() => onOpen(entry.name)} controls={<>{availability(entry)}{menu(entry)}</>} />)}
  </CatalogGroup>;
}
