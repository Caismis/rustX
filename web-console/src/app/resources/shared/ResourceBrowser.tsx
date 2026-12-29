import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { useSelector } from '@xstate/react';
import type { SkillDescriptor, SourceScope, SourceSettings, SourceTarget, TransferOperation, WorkspaceCatalogAuthority } from '../../../../../protocol/app-server/v107';
import type { AppServerClient } from '../../../client/app-server';
import { useTranslation } from '../../../locale/react';
import { CardMenu, type CardMenuItems } from '../../../presentation/catalog/CardMenu';
import { CatalogListSkeleton } from '../../../presentation/primitives/Skeleton';
import { IconEditOutline16, IconTrashOutline16 } from '../../../presentation/primitives/icons';
import { SkillIcon } from '../skills/SkillIcon';
import { SkillDeleteDialog } from '../skills/SkillDeleteDialog';
import { SkillDetail, SkillPreview, skillPreviewIdentity, type SkillDisplayWriter } from '../skills/SkillDetail';
import { useSkillCatalog } from '../skills/useSkillCatalog';
import { resourceCapability } from '../../settings/capability';
import { useSettingsActor } from '../../settings/machines/react';
import { PageTransactionProvider } from '../../settings/forms/bridge';
import { extensionEntries } from './inventory';
import { SkillAvailability } from './ResourceAvailability';
import { CatalogItem, CatalogGroup } from '../../../presentation/catalog/CatalogItem';
import type { CatalogView } from '../../../presentation/catalog/CatalogControls';
import { transferActions } from './ResourceTransfer';
import type { PluginFocus } from '../types';

const userTarget = { kind: 'user' } as const;
const rowKey = (scope: SourceScope, name: string) => `${scope}:${name}`;

export function ResourceBrowser({ active, onPause, client, source: observedSource, target, scope, revision, query, view, refresh, onRefresh, workspaceLabel, executionSession,
  bindDisplayWrite, bindDelete, onTransfer, transferDisabled, onCatalogState, onFocusChange, bodyDisabled = false, openPlugin }: {
  onPause: (skill: SkillDescriptor, paused: boolean) => Promise<void>;
  active: boolean; client: AppServerClient; source?: SourceSettings; target: SourceTarget; scope: SourceScope; revision?: string;
  bindDisplayWrite: (skill: SkillDescriptor) => SkillDisplayWriter | undefined;
  bindDelete: (owner: SourceScope, name: string, revision?: string | null) => (() => Promise<void>) | undefined;
  onTransfer?: (from: SourceScope, name: string, revision: string, operation: TransferOperation, taken: ReadonlySet<string>) => void;
  transferDisabled: boolean; workspaceLabel?: string; executionSession?: string;
  query: string; view: CatalogView; refresh: number; onRefresh: () => void;
  onCatalogState?: (state: { status: 'loading' | 'ready' | 'failed'; authority?: WorkspaceCatalogAuthority; clientAuthority?: boolean }) => void;
  onFocusChange?: (focused: boolean) => void; bodyDisabled?: boolean; openPlugin?: (focus: PluginFocus) => void;
}) {
  const tx = useTranslation();
  const [localRefresh, setLocalRefresh] = useState(0);
  const [preview, setPreview] = useState<{ key: string; identity: string }>();
  const [focus, setFocus] = useState<{ name: string; owner: SourceScope }>();
  useEffect(() => {
    onFocusChange?.(!!focus);
  }, [focus, onFocusChange]);
  useEffect(() => () => onFocusChange?.(false), [onFocusChange]);
  const [deleting, setDeleting] = useState<{ title: string; owner: SourceScope; path: string; inheritedPath?: string; remove: () => Promise<void> }>();
  const settings = useSettingsActor();
  const sourceReading = useSelector(settings, state => state.matches({ authority: { attached: 'reading' } }));
  const effective = useSkillCatalog(client, observedSource, active, scope, refresh + localRefresh, executionSession, target);
  const catalogStatus: 'loading' | 'ready' | 'failed' = !effective || effective.pending ? 'loading' : effective.error ? 'failed' : 'ready';
  const catalogAuthority = effective?.authority;
  const clientAuthority = effective?.clientAuthority;
  const canEditCatalog = catalogAuthority === 'authoring' || (catalogAuthority === 'client' && !executionSession);
  const canAuthorPolicy = scope === 'user' || canEditCatalog || (!executionSession && !clientAuthority);
  const source = canAuthorPolicy ? observedSource : undefined;
  if (scope === 'workspace' && !canEditCatalog && deleting) setDeleting(undefined);
  const reportCatalogState = useRef(onCatalogState);
  reportCatalogState.current = onCatalogState;
  useLayoutEffect(() => {
    reportCatalogState.current?.({ status: catalogStatus, authority: catalogAuthority, clientAuthority });
  }, [catalogAuthority, catalogStatus, clientAuthority]);
  const listed = effective?.skills ?? [];
  const descriptors = new Map(listed.map(skill => [rowKey(skill.provenance.source, skill.catalog.name), skill]));
  const catalogError = effective?.error;
  const entries = new Map(extensionEntries(source, scope, 'skill').map(entry => [rowKey(entry.owner, entry.name), entry]));
  for (const [key, skill] of descriptors) {
    if (entries.has(key)) continue;
    entries.set(key, {
      family: 'skill', name: skill.catalog.name, owner: skill.provenance.source, path: skill.catalog.location,
      relationship: skill.provenance.source === scope ? 'authored' : 'inherited', valid: true, diagnostics: [],
      capability: resourceCapability('skill'),
    });
  }
  const needle = query.trim().toLocaleLowerCase();
  const matches = [...entries.values()].filter(row => {
    const skill = descriptors.get(rowKey(row.owner, row.name));
    if (row.plugin || skill?.provenance.plugin) return false;
    return [row.name, row.path, skill?.catalog.description, skill?.display?.authored.display_name, skill?.display?.authored.short_description]
      .some(value => value?.toLocaleLowerCase().includes(needle));
  });
  if (preview && (skillPreviewIdentity(descriptors.get(preview.key)) !== preview.identity
    || !matches.some(row => rowKey(row.owner, row.name) === preview.key))) setPreview(undefined);
  const owned = matches.filter(row => row.owner === scope);
  const inherited = matches.filter(row => row.owner !== scope);

  const renderCard = (row: typeof matches[number]) => {
    const key = rowKey(row.owner, row.name);
    const skill = descriptors.get(key);
    const display = skill?.display;
    const operationRevision = skill?.operation_revision;
    const name = display?.authored.display_name ?? row.name;
    const inheritedPath = skill?.provenance.shadowed.find(source => source.source === 'user')?.location ?? row.shadowed;
    const invalidOverride = !skill && row.valid === false && row.owner === 'workspace' && !!inheritedPath;
    const invalid = invalidOverride ? effective?.diagnostics?.find(fact =>
      fact.kind === 'package_invalid' && fact.source === row.owner && fact.package === row.path) : undefined;
    const deleteRevision = invalid?.kind === 'package_invalid' ? invalid.revision : operationRevision;
    const items: CardMenuItems = !canEditCatalog ? [] : [
      ...(row.owner === scope && display?.revision ? [{ id: 'edit', label: tx('resources:skills.edit-display'), icon: <IconEditOutline16 /> }] : []),
      ...(operationRevision && onTransfer ? transferActions(tx, row.owner, transferDisabled || !effective || !!effective.error
        || effective.pending) : []),
      ...(row.owner === scope && (operationRevision || invalidOverride) ? [{ id: 'delete', label: tx(inheritedPath ? 'resources:skills.restore' : 'resources:skills.delete'), icon: <IconTrashOutline16 />, danger: true,
        disabled: !deleteRevision || effective?.pending }] : []),
    ];
    const controls = <>{source && revision !== undefined && skill?.disable_model_invocation === false
        && <SkillAvailability key={JSON.stringify([key, skill.pause_revision, refresh])} skill={skill}
          pending={sourceReading || !!effective?.pending} onPause={onPause} onRefresh={onRefresh} />}
      {!!items.length && <CardMenu label={tx('resources:card.actions', { p0: name })} items={items}
        onSelect={id => {
          setPreview(undefined);
          if (id === 'edit') {
            setFocus({ name: row.name, owner: row.owner });
          } else if (id === 'delete') {
            const remove = bindDelete(row.owner, row.name, deleteRevision);
            if (remove) setDeleting({ title: name, owner: row.owner, inheritedPath, path: (skill?.catalog.location ?? row.path).replace(/\/SKILL\.md$/, ''), remove });
          } else if (operationRevision && onTransfer) {
            const taken = new Set([...entries].filter(([other]) => other !== key).map(([, entry]) => entry.name));
            onTransfer(row.owner, row.name, operationRevision, id === 'copy-scope' ? 'copy' : 'move', taken);
          }
        }} />}
    </>;
    return <CatalogItem key={key} name={name} subtitle={view === 'list' && name !== row.name ? row.name : undefined}
      icon={<SkillIcon icon={display?.icon} />}
      description={display?.authored.short_description ?? skill?.catalog.description ?? ''}
      diagnostic={row.diagnostics[0] ?? (row.valid === false ? tx('resources:skills.invalid', { p0: row.path }) : skill?.paused ?
        tx(skill.pause_revision ? 'resources:skills.paused' : 'resources:skills.unavailable') : undefined)} onOpen={skill ? () => setPreview({ key, identity: skillPreviewIdentity(skill) }) : undefined} controls={controls}>
      {inheritedPath && <p className="text-xs text-muted-foreground wrap-anywhere">{tx('resources:skills.shadows', { p0: inheritedPath })}</p>}
      {active && preview?.key === key && <SkillPreview identity={preview.identity} client={client} name={row.name} title={name} display={display}
        scope={row.owner === 'user' ? tx('resources:scope.global') : workspaceLabel ?? tx('resources:scope.workspace')}
        target={target} executionSession={executionSession}
        references={Object.entries(source?.prospective_resources?.agents ?? {}).flatMap(([agent, profile]) =>
          profile.skills.some(entry => entry.name === row.name && entry.source === row.owner)
            || profile.diagnostics.some(item => item.kind === 'skill_unavailable' && item.detail.name === row.name) ? [agent] : [])}
        observation={skill?.operation_revision ? undefined : effective?.skills}
        controls={<fieldset disabled={bodyDisabled} className="flex min-w-0 flex-wrap items-center justify-end gap-1 border-0 m-0 p-0">{controls}</fieldset>}
        close={() => setPreview(undefined)} />}
    </CatalogItem>;
  };

  const deleteDialog = canEditCatalog && deleting && <SkillDeleteDialog name={deleting.title}
    scope={deleting.owner === 'user' ? tx('resources:scope.global') : workspaceLabel ?? tx('resources:scope.workspace')}
    path={deleting.path} inheritedPath={deleting.inheritedPath} close={() => setDeleting(undefined)} remove={async () => {
      try {
        await deleting.remove();
        setFocus(undefined);
      } finally {
        onRefresh();
      }
    }} />;

  if (active && focus) {
    const skill = descriptors.get(rowKey(focus.owner, focus.name));
    const plugin = skill?.provenance.plugin ?? entries.get(rowKey(focus.owner, focus.name))?.plugin;
    const remove = skill && !plugin && canEditCatalog ? bindDelete(focus.owner, focus.name, skill.operation_revision) : undefined;
    const writer = canEditCatalog && skill && !plugin ? bindDisplayWrite(skill) : undefined;
    return <>
      <PageTransactionProvider>
        <SkillDetail key={JSON.stringify([focus.owner, focus.name, executionSession])} client={client}
          target={focus.owner === 'user' ? userTarget : target} executionSession={focus.owner === 'workspace' ? executionSession : undefined}
          name={focus.name} identity={skillPreviewIdentity(skill)} display={skill?.display} owner={focus.owner} provenance={plugin} openPlugin={openPlugin}
          bodyDisabled={bodyDisabled}
          write={writer ? async (authored, upload, expected_revision) => {
            try { await writer(authored, upload, expected_revision); }
            finally { setLocalRefresh(value => value + 1); }
          } : undefined}
          onDelete={skill && remove ? () => setDeleting({ title: focus.name, owner: focus.owner, inheritedPath: skill.provenance.shadowed.find(source => source.source === 'user')?.location,
            path: skill.catalog.location.replace(/\/SKILL\.md$/, ''), remove }) : undefined}
          close={() => setFocus(undefined)} />
      </PageTransactionProvider>
      {deleteDialog}
    </>;
  }

  return <fieldset disabled={bodyDisabled} style={{ border: 0, padding: 0, margin: 0, minWidth: 0 }}>
    {effective?.diagnostics?.map(fact => fact.kind === 'source_root_invalid'
      ? <p key={fact.root} role="alert">{tx('resources:skills.incomplete', { p0: fact.root })}</p>
      : fact.kind === 'package_invalid' ? <p key={fact.package} role="alert">{tx('resources:skills.invalid', { p0: fact.package })}</p> : null)}
    {catalogError && <p role="alert">{catalogError}</p>}
    {!effective && !catalogError && !matches.length ? (
      <CatalogListSkeleton label={tx('resources:loading')} />
    ) : (
      <>
        <CatalogGroup label={tx(scope === 'user' ? 'resources:scope.global' : 'resources:scope.workspace')} count={owned.length} view={view}
          empty={<p role="status">{tx(needle ? 'resources:no-results' : 'resources:empty')}</p>}>
          {owned.map(renderCard)}
        </CatalogGroup>
        {!!inherited.length && <CatalogGroup label={tx('resources:scope.inherited')} count={inherited.length} view={view} empty={null}>
          {inherited.map(renderCard)}
        </CatalogGroup>}
      </>
    )}
    {deleteDialog}
  </fieldset>;
}
