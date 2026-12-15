import { useTranslation } from '../../locale/react';
/* Copyright (c) 2026 DeepSeek. MIT. Adapted Settings shell; see PROVENANCE.md. */
import type { Theme } from '../appearance';
import { useState, type ReactNode } from 'react';
import { PageScopeToolbar, PageRefreshButton, ScopeNavContext } from './ScopeToolbar';
import { PageTransactionProvider } from './forms/bridge';
import { useNavigationGuard } from './forms/guard';
import { SettingsBackButton, SettingsPageShell, SettingsGroup } from '../../presentation/settings/SettingsPageShell';
import { SettingsPageSkeleton } from '../../presentation/primitives/Skeleton';
import { shallowEqual, useSelector } from '@xstate/react';
import type { AppServerClient } from '../../client/app-server';
import { Button } from '@/components/ui/button';
import { UnitForm } from './forms/bridge';
import { settingsContentCss } from '../../presentation/settings/settingsContentCss';
import { SourceContext } from './source-context';
import { SettingsActorContext, useSettingsTarget } from './machines/react';
import { mutationOutcome } from './machines/settings-target';
import { configurationSystem, type TransactionOwner } from './machines/system';
import { SettingsPanel } from '../../presentation/settings/SettingsRoot';
import {
  IconAgentPresetOutline16, IconCodeOutline16, IconDataOutline16, IconPersonalizationOutline16,
  IconPluginPinwheelOutline16, IconShieldOutline16,
} from '../../presentation/primitives/icons';
import type { ConnectionController } from '../../connection/controller';
import { ConnectionSettings } from './ConnectionSettings';
import type { WorkspaceAssociations } from '../../workspaces/associations';
import type { ProductHostWorkspaces } from '../../../shared/workspaces/host';
import { GeneralPage } from './general/GeneralPage';
import { SettingsFeedback, SettingsNotice } from './SettingsFeedback';
import { ModelsPage } from './models/ModelsPage';
import { AgentPage } from './agent/AgentPage';
import { ToolsPage } from './tools/ToolsPage';
import { ExtensionsPage, type ExtensionFilter } from './extensions/ExtensionsPage';
import { AdvancedPage } from './advanced/AdvancedPage';
import {
  catalogIdentities, catalogProfiles, configAuthoring, settingsLifecycle,
  settingsTargetKey, settingsTargetScope, type SettingsTarget,
} from './projection';
import {
  admitsFocus, connectionFocus, settingsPages,
  type FocusMap, type SettingsFocus, type SettingsNavigationActor, type SettingsPage,
} from './machines/navigation';
import { Textarea } from '@/components/ui/textarea';

export interface SettingsProps {
  openSubagents?: () => void;
  client: AppServerClient; host?: ProductHostWorkspaces; associations?: WorkspaceAssociations;
  theme?: Theme; setTheme?: (theme: Theme) => void;
  /** The client-owned connection, rendered only where navigation admits the
   * Connection surface. Its presence authorizes nothing. */
  connection: ConnectionController;
  /** Shell visibility; retained presentation never owns the primary route. */
  visible?: boolean;
  /** The owner of which target Settings is bound to,
   * which page it shows and which detail is focused inside that page. This
   * component renders shell navigation as it is; resource pages may select
   * their own configuration owner without retargeting the shell. */
  navigation: SettingsNavigationActor;
}

/** Each primary page's glyph from the existing Harness icon family. They tell
 * the pages apart at a glance; the page label stays the accessible name, so
 * nothing depends on recognizing a glyph or a color. */
const pageIcons: Record<SettingsPage, () => ReactNode> = {
  general: () => <IconPersonalizationOutline16 />,
  models: () => <IconDataOutline16 />,
  agent: () => <IconAgentPresetOutline16 />,
  tools: () => <IconShieldOutline16 />,
  extensions: () => <IconPluginPinwheelOutline16 />,
  advanced: () => <IconCodeOutline16 />,
};

/** Test-only inspection of the live transaction owners of one client, for the
 * regression that proves a confirmed commit leaves no secret-bearing authored
 * payload reachable. Production code never reads it. */
export function settingsTransactionOwners(client: AppServerClient): readonly TransactionOwner[] {
  return configurationSystem(client).transactionOwners();
}

/** The Settings presentation of one exact configuration owner, organized
 * around six product pages.
 *
 * Product organization is presentation and nothing else. Native scope
 * authority, semantic-unit identities, exact-CAS writes, application state and
 * Session adoption are unchanged underneath: what moved is which page a control
 * appears on, not who owns the value it edits.
 *
 * This component owns no asynchronous configuration semantics at all. Target
 * lifetime, authoritative read ordering, mutation submission, definitive
 * acknowledgement, authoritative reread, per-unit CAS transactions and the
 * single level-triggered convergence obligation all belong to the Settings
 * authority actor this presentation attaches to. Opening, closing, changing
 * page, focusing a detail and switching target are presentation events; none of
 * them cancels a native commit or discards an editing transaction. */
export function Settings(props: SettingsProps) {
  const tx = useTranslation();
  const visible = props.visible ?? true;
  const [visited, setVisited] = useState(visible);
  if (visible && !visited) setVisited(true);
  const view = useSelector(props.navigation, snapshot => ({
    target: snapshot.context.target, page: snapshot.context.page, focus: snapshot.context.focus,
    targetReady: snapshot.context.targetReady, resolving: snapshot.matches('resolvingOwner'),
  }), shallowEqual);
  if (!view.targetReady) return <section aria-label={tx('settings:settings.settings')} data-settings-owner-pending aria-busy={view.resolving}>
    {view.resolving
      ? <SettingsPageSkeleton label={tx('settings:navigation.resolving')} />
      : <p role="status">{tx('settings:navigation.unavailable')}</p>}
  </section>;
  return (visited || visible) && <SettingsPageContent {...props} visible={visible} target={view.target} page={view.page} focus={view.focus} />;
}



function SettingsPageContent({ openSubagents, client, host, theme = 'system', setTheme, connection, navigation, target, page: current, focus, visible = true }: SettingsProps & {
  target: SettingsTarget; page: SettingsPage; focus: FocusMap;
}) {
  const tx = useTranslation();
  const activeTarget = target;
  const guard = useNavigationGuard();
  const [extensionQuery, setExtensionQuery] = useState('');
  const [extensionFilter, setExtensionFilter] = useState<ExtensionFilter>('all');
  // The navigation machine admits only pages and details this owner
  // authorizes, so the page and focus are rendered exactly as they are.
  const { actor, transport } = useSettingsTarget(client, activeTarget, host);
  const onFocus = (next?: SettingsFocus) => navigation.send({ type: 'FOCUS', focus: next });
  // Scope switching is page-level navigation: a dirty page asks first.
  const scopeNav = {
    target: activeTarget,
    lastWorkspaceId: useSelector(navigation, snapshot => snapshot.context.lastWorkspaceId),
    host,
    open: (next: SettingsTarget) => guard.guard(() => {
      navigation.send({ type: 'OPEN', target: next });
      navigation.send({ type: 'SELECT', page: current });
    }),
  };
  const scope = settingsTargetScope(activeTarget);
  // The fresh authoritative observation, and the last one demoted to stale
  // presentation data by a presentation or generation boundary. Rendering the
  // stale value keeps the presentation continuous across a page return; it is
  // never treated as current — the machine owes a fresh read on every ATTACH,
  // and authoring stays closed until that read is adopted.
  const observed = useSelector(actor, snapshot => snapshot.context.observation);
  // A View details inspection awaiting this owner's Auto Repair details.
  const inspection = useSelector(navigation, snapshot => snapshot.context.inspection);
  const source = useSelector(actor, snapshot => snapshot.context.observation ?? snapshot.context.staleObservation);
  const readError = useSelector(actor, snapshot => snapshot.context.readError);
  const convergenceError = useSelector(actor, snapshot => snapshot.context.convergenceError);
  const reconciling = useSelector(actor, snapshot => snapshot.matches({ maintenance: 'reconciling' }));
  const maintenanceError = useSelector(actor, snapshot => snapshot.context.maintenanceError);
  const outcome = useSelector(actor, mutationOutcome, shallowEqual);
  const busy = useSelector(actor, snapshot => snapshot.matches({ mutation: 'submitting' }));
  // A successful authoritative read clears only the read error it answers, so
  // "this target is observable" is exactly "no read failure is outstanding".
  const targetValid = !readError;
  const selected = source?.[scope];
  // Whether this scope's `rustx.toml` admits structured semantic-unit editing,
  // decided once for every page whose editors author it. A malformed document
  // admits exactly one mutation — `repair_config` — and no editor may advertise
  // any other, while the independent resource documents keep their own
  // authority.
  const config = configAuthoring(source, scope);
  // One identity-discovery rule for every model selector, shared with the
  // Models page: this scope's authored identities, plus the native effective
  // ones for a Workspace when resolution produced them.
  const models = catalogIdentities(source, scope, 'models');
  const profiles = catalogProfiles(source, scope);
  const lifecycle = settingsLifecycle({ connection: transport.connection, hasSource: !!observed && !reconciling, targetValid, readError });
  // A page change remounts the editor subtree so its local picker state does
  // not leak across pages. Editing transactions are deliberately not part of
  // that subtree, and the key deliberately carries no source revision, so
  // neither a page change nor an authoritative read can remount a dirty form.
  const editorKey = `${transport.endpoint ?? ''}|${transport.authorityRevision ?? 0}|${settingsTargetKey(activeTarget)}:${current}`;
  const connectionFocused = current === 'advanced' && focus.advanced?.kind === 'connection';
  // Whether this owner's Advanced page reaches Connection at all is the
  // navigation capability, not whether a connection controller exists.
  const connectionReachable = current === 'advanced' && admitsFocus(target, 'advanced', connectionFocus);

  // Authoring stays closed until the target holds a current authoritative
  // observation. A mutation in flight does not close it: every other unit
  // stays editable, and whether any unit may submit is the actor's one
  // target-wide admission fact, which each unit form reads.
  const editable = !!selected && !!observed && !reconciling && targetValid && transport.connection === 'connected';
  const structured = config.state === 'structured';
  const bodyDisabled = !editable;
  const body = !source || !selected ? null : <>
    {current === 'models' && (structured
      ? <ModelsPage client={client} host={host} target={target} source={source} scope={scope} revision={config.revision} models={models} profiles={profiles} focus={focus.models} onFocus={onFocus} onRefresh={editable ? () => actor.send({ type: 'REFRESH' }) : undefined} bodyDisabled={bodyDisabled} />
      : <MalformedPage title={tx('settings:page.models')} config={config} bodyDisabled={bodyDisabled} />)}
    {current === 'agent' && (structured || scope === 'user' && source.global_guidance
      ? <AgentPage scope={scope} config={structured ? config : undefined}
        closed={!structured && config.state === 'malformed' ? <><MalformedNotice config={config} /><RepairSourceForm revision={config.revision} /></> : undefined}
        globalGuidance={scope === 'user' ? source.global_guidance : undefined} bodyDisabled={bodyDisabled} />
      : <MalformedPage title={tx('settings:page.agent')} config={config} bodyDisabled={bodyDisabled} />)}
    {current === 'tools' && (structured
      ? <ToolsPage openSubagents={openSubagents} client={client} focus={focus.tools?.name} openExtensions={() => guard.guard(() => {
        navigation.send({ type: 'SELECT', page: 'extensions' });
      })} source={source} document={config.document} scope={scope} revision={config.revision} bodyDisabled={bodyDisabled} />
      : <MalformedPage title={tx('settings:page.tools')} config={config} bodyDisabled={bodyDisabled} />)}
    {/* A malformed configuration closes extension grants, while the native
        managed-Python inventory remains available for inspection. */}
    {current === 'extensions' && <ExtensionsPage source={source} scope={scope}
      query={extensionQuery} setQuery={setExtensionQuery} origin={focus.tools?.name}
      configure={name => guard.guard(() => {
        navigation.send({ type: 'SELECT', page: 'tools' });
        onFocus({ kind: 'tool', name });
      })}
      revision={structured ? config.revision : undefined} focus={focus.extensions} onFocus={next => guard.guard(() => onFocus(next))}
      filter={extensionFilter} onFilter={next => guard.guard(() => setExtensionFilter(next))} refresh={() => actor.send({type:'RECONCILE'})} refreshing={busy || reconciling}
      scopeControl={<PageScopeToolbar />} bodyDisabled={bodyDisabled} />}
    {current === 'advanced' && (structured
      ? <AdvancedPage source={source} scope={scope}
        config={{ document: config.document, revision: config.revision }}
        repairFocused={focus.advanced?.kind === 'auto_repair'}
        inspection={inspection}
        repairPresented={observed && targetValid ? receiptId => navigation.send({ type: 'INSPECTED', receiptId, source: scope === 'user' ? { kind: 'user' } : observed.target }) : undefined}
        closed={<MalformedNotice config={config} />}
        openConnection={connectionReachable ? () => guard.guard(() => onFocus(connectionFocus)) : undefined}
        busy={busy} targetValid={targetValid} bodyDisabled={bodyDisabled} />
      : config.state === 'malformed'
        ? <AdvancedPage source={source} scope={scope}
          config={undefined}
          repairFocused={focus.advanced?.kind === 'auto_repair'}
          inspection={inspection}
          repairPresented={undefined}
          closed={<><MalformedNotice config={config} /><RepairSourceForm revision={config.revision} /></>}
          busy={busy} targetValid={targetValid} bodyDisabled={bodyDisabled} />
        : <MalformedPage title={tx('settings:page.advanced')} config={config} bodyDisabled={bodyDisabled} />)}
  </>;

  const pages = settingsPages(target).map(id => ({ id, label: tx(`settings:page.${id}`), icon: pageIcons[id]() }));
  // Fallback/error states render the same shell each page uses, with the same
  // title — a retry must not swap "Models" for "Model Settings" or reflow
  // the header.
  const loadedTitles: Record<SettingsPage, string> = {
    general: tx('settings:general-page.general'),
    models: tx('settings:models-page.models'),
    agent: tx('settings:agent-page.agent'),
    tools: tx('settings:tools-page.tools-amp-permissions'),
    extensions: tx('settings:extensions-page.extensions'),
    advanced: tx('settings:advanced-page.advanced'),
  };
  const pageTitle = loadedTitles[current] ?? tx(`settings:page.${current}`);
  return <SettingsFeedback active={visible}><SettingsPanel pages={pages} activeId={current} visible={visible}
    onSelect={id => guard.guard(() => navigation.send({ type: 'SELECT', page: id as SettingsPage }))}>
    <section className={settingsContentCss.surface} data-settings-section={current} data-lifecycle={lifecycle} aria-busy={busy}>
      <SettingsActorContext value={actor}><SourceContext value={source}><ScopeNavContext value={scopeNav}>
        {current === 'general'
          ? <PageTransactionProvider><GeneralPage theme={theme} setTheme={setTheme} /></PageTransactionProvider>
          : connectionFocused
            ? <SettingsPageShell
                className={`${settingsContentCss.settings} ${settingsContentCss.page}`}
                title={tx('settings:connection-settings.connection')}
                breadcrumb={
                  <SettingsBackButton
                    label={tx('settings:settings.back-to-advanced')}
                    current={tx('settings:connection-settings.connection')}
                    onClick={() => onFocus(undefined)}
                  />
                }
                toolbar={<><PageScopeToolbar /><PageRefreshButton /></>}
                footer={null}
              >
                <ConnectionSettings connection={connection} client={client} />
              </SettingsPageShell>
            : !source ? <SettingsPageShell className={`${settingsContentCss.settings} ${settingsContentCss.page}`} title={pageTitle} toolbar={<><PageScopeToolbar /><PageRefreshButton /></>} footer={null}>
                {/* Connection is client-owned global configuration: it never
                    waits for a source read, unlike every unit editor. */}
                {connectionReachable && <SettingsGroup title={tx('settings:connection-settings.connection')}>
                  <div><Button variant="outline" size="sm" onClick={() => onFocus(connectionFocus)}>{tx('settings:connection-settings.connection')}</Button></div>
                </SettingsGroup>}
                {lifecycle === 'loading' || lifecycle === 'connecting'
                  ? <SettingsPageSkeleton bodyOnly lifecycle={lifecycle} label={tx(lifecycle === 'connecting' ? 'settings:copy.configuration-is-shown-once-the-app-server-connection-is-established' : 'settings:copy.reading-this-source-from-the-app-server-nothing-is-shown-until-native-answers')} />
                  : <SourcePending lifecycle={lifecycle} retry={lifecycle === 'failed' ? () => actor.send({ type: 'REFRESH' }) : undefined} />}
              </SettingsPageShell>
            : <div key={editorKey} className={settingsContentCss.editorFrame}><PageTransactionProvider>{body}</PageTransactionProvider>
            </div>}
        <div className={settingsContentCss.surfaceNotices}>
          <SettingsNotice text={convergenceError || maintenanceError}/>
          <SettingsNotice text={outcome.kind === 'uncertain' ? tx('settings:settings.save-outcome-uncertain-authority-is-reread-the-write-is-never-re') : undefined}/>
          <SettingsNotice text={readError ? `${tx('settings:settings.source-read-failed')} ${readError}` : undefined}/>
        </div>
      </ScopeNavContext></SourceContext></SettingsActorContext>
    </section>
  </SettingsPanel></SettingsFeedback>;
}

/** The page body before this target has any projection to present — not even
 * a stale one. Loading, connecting and unavailable are different states, and
 * none of them is shown as an empty configuration. */
function SourcePending({ lifecycle, retry }: { lifecycle: ReturnType<typeof settingsLifecycle>; retry?: () => void }) {
  const tx = useTranslation();
  const text = lifecycle === 'failed' ? tx('settings:copy.no-configuration-can-be-shown-until-the-source-is-read-reload-configuration-to-try-again')
    : lifecycle === 'connecting' ? tx('settings:copy.configuration-is-shown-once-the-app-server-connection-is-established')
      : tx('settings:copy.reading-this-source-from-the-app-server-nothing-is-shown-until-native-answers');
  return <div className={settingsContentCss.pending} data-lifecycle={lifecycle} aria-busy={lifecycle === 'loading' || lifecycle === 'connecting'}>
    <p>{text}</p>
    {retry && <Button variant="outline" size="sm" onClick={retry}>{tx('common:session-configuration.retry')}</Button>}
  </div>;
}

/** The malformed-`rustx.toml` page: the diagnostic plus the single
 * `repair_config` mutation the source contract admits, committed by the
 * repair form's own explicit Save. */
function MalformedPage({ title, config, bodyDisabled = false }: {
  title: string;
  bodyDisabled?: boolean;
  config: { state: 'malformed'; path: string; diagnostic?: string; revision: string } | { state: 'structured' } | { state: 'unavailable' };
}) {
  if (config.state !== 'malformed') return null;
  return <SettingsPageShell title={title} toolbar={<><PageScopeToolbar /><PageRefreshButton /></>} bodyDisabled={bodyDisabled} footer={null}>
    <div className={settingsContentCss.page}>
      <MalformedNotice config={config} />
      <RepairSourceForm revision={config.revision} />
    </div>
  </SettingsPageShell>;
}

/** The one mutation a malformed `rustx.toml` admits, fenced on its exact
 * current revision. It exists only while the source contract is invalid. */
function RepairSourceForm({ revision }: { revision: string }) {
  const tx = useTranslation();
  // A structured repair commits through its own Save, wherever it renders.
  return <UnitForm title={tx('settings:settings.repair-invalid-source')} blank="" revision={revision} removable={false}
    presentation="dialog" saveLabel={tx('settings:bridge.save')}
    mutation={replacement => ({ kind: 'repair_config', document: replacement ?? '' })}>
    {(value, change) => <label className="flex flex-col gap-1.5 min-w-0 text-[13px] font-medium text-foreground">{tx('settings:settings.replacement-toml')}<Textarea value={value} onChange={event => change(event.target.value)} /></label>}
  </UnitForm>;
}

/** Keep the actual parse error next to the configuration repair action. */
function MalformedNotice({ config }: {
  config: { state: 'malformed'; path: string; diagnostic?: string } | { state: 'structured' } | { state: 'unavailable' };
}) {
  const tx = useTranslation();
  if (config.state !== 'malformed') return null;
  return <>
    <p role="status">{tx('settings:settings.structured-editing-is-unavailable-because')}{' '}{config.path} {tx('settings:settings.violates-the-source-contract-repair-it-to-edit-again')}</p>
    <SettingsNotice text={config.diagnostic ?? tx('settings:source.not-loaded')}/>
  </>;
}
