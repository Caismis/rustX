import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { useSelector } from '@xstate/react';
import type { SkillDescriptor, SourceScope, SourceSettings, SourceTarget, TransferOperation, WorkspaceCatalogAuthority } from '../../../../../protocol/app-server/v87';
import type { AppServerClient } from '../../../client/app-server';
import { useTranslation } from '../../../locale/react';
import { CardMenu, type CardMenuItems } from '../../../presentation/catalog/CardMenu';
import { CatalogListSkeleton } from '../../../presentation/primitives/Skeleton';
import { IconEditOutline16, IconTrashOutline16 } from '../../../presentation/primitives/icons';
import { SkillIcon } from '../skills/SkillIcon';
import { SkillDeleteDialog } from '../skills/SkillDeleteDialog';
import { SkillDetail, type SkillDisplayWriter } from '../skills/SkillDetail';
import { useSkillCatalog } from '../skills/useSkillCatalog';
import { useSettingsActor } from '../../settings/machines/react';
import { PageTransactionProvider } from '../../settings/forms/bridge';
import { extensionEntries } from './inventory';
import { ResourceAvailability, SkillSelectionPolicy } from './ResourceAvailability';
import { ResourceCard, ResourceGroup } from './ResourceCards';
import type { CatalogView } from '../../../presentation/catalog/CatalogControls';
import { transferActions } from './ResourceTransfer';
import { PluginProvenanceLink } from '../plugins/PluginProvenanceLink';
import type { PluginFocus } from '../types';

const userTarget = { kind: 'user' } as const;
const rowKey = (scope: SourceScope, name: string) => `${scope}:${name}`;

/** Default-enabled names from a settled catalog. A pending or failed
 * rescan is not a complete directory, so it cannot expand `all` into an exact
 * list. Exact edits and none/all/inherit do not use this list. */
export function defaultEnabledSkillNames(catalog: { pending?: boolean; error?: string; skills: readonly { disable_model_invocation: boolean; enabled_by_default: boolean; catalog: { name: string } }[] } | undefined): string[] | undefined {
  if (!catalog || catalog.pending || catalog.error) return undefined;
  return catalog.skills.filter(skill => !skill.disable_model_invocation && skill.enabled_by_default).map(skill => skill.catalog.name);
}

export function ResourceBrowser({ active, client, source: observedSource, target, scope, revision, query, view, refresh, onRefresh, workspaceLabel, executionSession,
  bindDisplayWrite, bindDelete, onTransfer, transferDisabled, onCatalogState, onFocusChange, bodyDisabled = false, openPlugin }: {
  active: boolean; client: AppServerClient; source?: SourceSettings; target: SourceTarget; scope: SourceScope; revision?: string;
  bindDisplayWrite: (skill: SkillDescriptor) => SkillDisplayWriter | undefined;
  bindDelete: (skill: SkillDescriptor) => (() => Promise<void>) | undefined;
  onTransfer?: (from: SourceScope, name: string, revision: string, operation: TransferOperation, taken: ReadonlySet<string>) => void;
  transferDisabled: boolean; workspaceLabel?: string; executionSession?: string;
  query: string; view: CatalogView; refresh: number; onRefresh: () => void;
  onCatalogState?: (state: { status: 'loading' | 'ready' | 'failed'; authority?: WorkspaceCatalogAuthority; clientAuthority?: boolean }) => void;
  onFocusChange?: (focused: boolean) => void; bodyDisabled?: boolean; openPlugin?: (focus: PluginFocus) => void;
}) {
  const tx = useTranslation();
  const [localRefresh, setLocalRefresh] = useState(0);
  // The writer is rebound from the live descriptor on every render — never
  // stored — so each save fences the revision the draft was actually seeded
  // from and binds under the current endpoint and authority.
  const [focus, setFocus] = useState<{ name: string; owner: SourceScope }>();
  useEffect(() => {
    onFocusChange?.(!!focus);
  }, [focus, onFocusChange]);
  useEffect(() => () => onFocusChange?.(false), [onFocusChange]);
  const [deleting, setDeleting] = useState<{ title: string; owner: SourceScope; path: string; remove: () => Promise<void> }>();
  const settings = useSettingsActor();
  const sourceReading = useSelector(settings, state => state.matches({ authority: { attached: 'reading' } }));
  const effective = useSkillCatalog(client, observedSource, active, scope, refresh + localRefresh, executionSession, target);
  const global = useSkillCatalog(client, observedSource, active && scope === 'workspace', 'user', refresh + localRefresh);
  const catalogStatus: 'loading' | 'ready' | 'failed' = !effective || effective.pending ? 'loading' : effective.error ? 'failed' : 'ready';
  // A source refresh keeps the last response's authority while the follow-up
  // request is pending. The response that supplies the rows also gates edits.
  const catalogAuthority = effective?.authority;
  const clientAuthority = effective?.clientAuthority;
  const canEditCatalog = catalogAuthority === 'authoring';
  // The authored selection policy has its own source and revision. A
  // discovery failure cannot invalidate an independent source, but Client
  // authority or a typed execution refusal withdraws authoring claims.
  const canAuthorPolicy = scope === 'user' || canEditCatalog
    || (!executionSession && catalogAuthority !== 'client' && !clientAuthority);
  const source = canAuthorPolicy ? observedSource : undefined;
  if (scope === 'workspace' && !canEditCatalog && deleting) setDeleting(undefined);
  const reportCatalogState = useRef(onCatalogState);
  reportCatalogState.current = onCatalogState;
  useLayoutEffect(() => {
    reportCatalogState.current?.({ status: catalogStatus, authority: catalogAuthority, clientAuthority });
  }, [catalogAuthority, catalogStatus, clientAuthority]);
  const listed = effective?.skills ?? [];
  // The effective catalog drives selection. Global's own catalog keeps shadowed
  // definitions accessible by their exact owning scope.
  const skills = scope === 'workspace' && global && !global.error
    ? [...listed.filter(skill => skill.provenance.source === 'workspace'), ...global.skills]
    : listed;
  const descriptors = new Map(skills.map(skill => [rowKey(skill.provenance.source, skill.catalog.name), skill]));
  // A source read in flight has not yet produced the catalog's source. Withhold
  // names until that read and the catalog are both settled, so all→exact cannot
  // start on the previous directory.
  const skillNames = sourceReading ? undefined : defaultEnabledSkillNames(effective);
  const selectable = new Set(listed.map(skill => rowKey(skill.provenance.source, skill.catalog.name)));
  const catalogError = effective?.error ?? global?.error;
  const entries = new Map(extensionEntries(source, scope, 'skill').map(entry => [rowKey(entry.owner, entry.name), entry]));
  for (const [key, skill] of descriptors) {
    if (entries.has(key)) continue;
    entries.set(key, {
      family: 'skill', name: skill.catalog.name, owner: skill.provenance.source, path: skill.catalog.location,
      relationship: skill.provenance.source === scope ? 'authored' : 'inherited', valid: true, diagnostics: [],
      capability: {family:'skill', inventory:'native', authoring:'none', selection:'skills', preparation:false, diagnostics:true},
    });
  }
  const needle = query.trim().toLocaleLowerCase();
  const matches = [...entries.values()].filter(row => {
    const skill = descriptors.get(rowKey(row.owner, row.name));
    return [row.name, row.path, skill?.catalog.description, skill?.display?.authored.display_name, skill?.display?.authored.short_description]
      .some(value => value?.toLocaleLowerCase().includes(needle));
  });
  const owned = matches.filter(row => row.owner === scope);
  const inherited = matches.filter(row => row.owner !== scope);

  const renderCard = (row: typeof matches[number]) => {
    const key = rowKey(row.owner, row.name);
    const skill = descriptors.get(key);
    const display = skill?.display;
    const operationRevision = skill?.operation_revision;
    const name = display?.authored.display_name ?? row.name;
    const plugin = skill?.provenance.plugin ?? row.plugin;
    const items: CardMenuItems = !canEditCatalog || plugin ? [] : [
      ...(display?.revision ? [{ id: 'edit', label: tx('resources:skills.edit-display'), icon: <IconEditOutline16 /> }] : []),
      ...(operationRevision && onTransfer ? transferActions(tx, row.owner, transferDisabled || !effective || !!effective.error
        || effective.pending || !global || !!global.error || global.pending) : []),
      ...(operationRevision ? [{ id: 'delete', label: tx('resources:skills.delete'), icon: <IconTrashOutline16 />, danger: true,
        disabled: row.owner === 'user' && scope === 'workspace' ? global?.pending : effective?.pending }] : []),
    ];
    return <ResourceCard key={key} name={name} subtitle={name === row.name ? undefined : row.name}
      icon={<SkillIcon icon={display?.icon} />}
      description={display?.authored.short_description ?? skill?.catalog.description ?? ''}
      diagnostic={row.diagnostics[0]} onOpen={() => setFocus({ name: row.name, owner: row.owner })}
      menu={skill && !!items.length && <CardMenu label={tx('resources:card.actions', { p0: name })} items={items}
        onSelect={id => {
          if (id === 'edit') {
            setFocus({ name: row.name, owner: row.owner });
          } else if (id === 'delete') {
            const remove = bindDelete(skill);
            if (remove) setDeleting({ title: name, owner: row.owner, path: skill.catalog.location.replace(/\/SKILL\.md$/, ''), remove });
          } else if (operationRevision && onTransfer) {
            const taken = new Set([...entries].filter(([other]) => other !== key).map(([, entry]) => entry.name));
            onTransfer(row.owner, row.name, operationRevision, id === 'copy-scope' ? 'copy' : 'move', taken);
          }
        }} />}
      actions={plugin && <PluginProvenanceLink provenance={plugin} open={openPlugin} />}
      availability={!plugin && source && revision !== undefined && selectable.has(key) && skill?.disable_model_invocation === false
        && <ResourceAvailability family="skill" name={row.name} valid={row.valid} source={source} scope={scope} revision={revision}
          skillNames={skillNames} skillEnabledByDefault={skill.enabled_by_default} />} />;
  };

  const deleteDialog = canEditCatalog && deleting && <SkillDeleteDialog name={deleting.title}
    scope={deleting.owner === 'user' ? tx('resources:scope.global') : workspaceLabel ?? tx('resources:scope.workspace')}
    path={deleting.path} close={() => setDeleting(undefined)} remove={async () => {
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
    const writer = canEditCatalog && skill && !plugin ? bindDisplayWrite(skill) : undefined;
    return <>
      <PageTransactionProvider>
        <SkillDetail key={JSON.stringify([focus.owner, focus.name, executionSession])} client={client}
          target={focus.owner === 'user' ? userTarget : target} executionSession={focus.owner === 'workspace' ? executionSession : undefined}
          name={focus.name} display={skill?.display} owner={focus.owner} provenance={plugin} openPlugin={openPlugin}
          bodyDisabled={bodyDisabled}
          write={writer ? async (authored, upload, expected_revision) => {
            try { await writer(authored, upload, expected_revision); }
            finally { setLocalRefresh(value => value + 1); }
          } : undefined}
          onDelete={!plugin && canEditCatalog && skill && bindDelete(skill) ? () => setDeleting({ title: focus.name, owner: focus.owner,
            path: skill.catalog.location.replace(/\/SKILL\.md$/, ''), remove: bindDelete(skill)! }) : undefined}
          close={() => setFocus(undefined)} />
      </PageTransactionProvider>
      {deleteDialog}
    </>;
  }

  return <fieldset disabled={bodyDisabled} style={{ border: 0, padding: 0, margin: 0, minWidth: 0 }}>
    {source && revision !== undefined && <SkillSelectionPolicy source={source} scope={scope} revision={revision} skillNames={skillNames} />}
    {catalogError && <p role="alert">{catalogError}</p>}
    {!effective && !catalogError && !matches.length ? (
      <CatalogListSkeleton label={tx('resources:loading')} />
    ) : (
      <>
        <ResourceGroup label={tx('resources:scope.owned')} count={owned.length} view={view}
          empty={<p role="status">{tx(needle ? 'resources:no-results' : 'resources:empty')}</p>}>
          {owned.map(renderCard)}
        </ResourceGroup>
        {!!inherited.length && <ResourceGroup label={tx('resources:scope.inherited')} count={inherited.length} view={view} empty={null}>
          {inherited.map(renderCard)}
        </ResourceGroup>}
      </>
    )}
    {deleteDialog}
  </fieldset>;
}
