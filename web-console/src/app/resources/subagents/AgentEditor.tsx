/* Copyright (c) 2026 DeepSeek. MIT. Adapted resource controls; see PROVENANCE.md. */
import { useEffect, useId, useRef, useState } from 'react';
import clsx from 'clsx';
import type { NamedAgentProfileDocument, SourceScope, SourceSettings } from '../../../../../protocol/app-server/v100';
import type { AppServerClient } from '../../../client/app-server';
import { useTranslation } from '../../../locale/react';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Switch } from '@/components/ui/switch';
import { ChevronRightIcon, SlidersHorizontalIcon, WrenchIcon } from 'lucide-react';
import { Textarea } from '@/components/ui/textarea';
import { catalogCss } from '../../../presentation/catalog/catalogCss';
import { IconPicker } from '../../../presentation/primitives/IconPicker';
import { SettingsBackButton, SettingsPageShell } from '../../../presentation/settings/SettingsPageShell';
import { settingsContentCss } from '../../../presentation/settings/settingsContentCss';
import { DefinitionNotice, PageTransactionFooter, UnitOutcomeNotice, UnitReset, usePageTransaction, useUnitEditing } from '../../settings/forms/bridge';
import { SecondsField } from '../../settings/forms/controls';
import { useNavigationGuard } from '../../settings/forms/guard';
import { Choice, ConfirmAction } from '../../settings/primitives/aria';
import { AgentModelOptions, ModelProfileChoice, type ModelProfiles } from '../../settings/models/ModelsPage';
import { SettingsNotice } from '../../settings/SettingsFeedback';
import { SettingsScopeMenu } from '../../settings/SettingsScopeMenu';
import type { SettingsTarget } from '../../settings/projection';
import type { ProductHostWorkspaces } from '../../../../shared/workspaces/host';
import { extensionEntries } from '../shared/inventory';
import type { McpCatalog } from '../../tool-catalog';
import { subagentsCss } from './subagentsCss';
import { InstanceTools } from '../../settings/tools/InstanceTools';
import { EffectiveTools } from '../../settings/tools/EffectiveTools';
import { AgentResources } from './AgentResources';
import { AgentIcon } from './AgentIcon';

export type AgentDraft = NamedAgentProfileDocument & { name?: string };

interface Props {
  source: SourceSettings; target: SettingsTarget; host?: ProductHostWorkspaces; name?: string;
  models: string[]; profiles: ModelProfiles; initialDraft?: AgentDraft;
  client?: AppServerClient; executionSession?: string; discover?: boolean; editable?: boolean;
  mcpCatalog?: McpCatalog;
  listingAuthority?: string;
  openPermissions?: (name: string, owner: SourceScope) => void;
  onScopeChange?: (target: SettingsTarget, draft: AgentDraft) => void;
  onClose: () => void;
}

export function AgentEditor({
  source, target, host, name, models, profiles, initialDraft, client, executionSession,
  discover = true, editable = true, mcpCatalog, listingAuthority, openPermissions, onScopeChange, onClose,
}: Props) {
  const tx = useTranslation();
  const scope = target.kind;
  const creating = name === undefined;
  const current = source.agents.find(agent => agent.scope === scope && agent.name === name);
  const unit = useUnitEditing<AgentDraft>({
    onSaved: onClose,
    draftKey: creating ? 'create-subagent' : undefined,
    authoredPresent: current !== undefined,
    authored: current?.source.authored ?? undefined,
    blank: initialDraft ?? {},
    revision: current?.source.revision ?? source.absent_resource_revision,
    mutation: value => {
      const { name: draftName, ...authored } = value ?? {};
      return { kind: 'agent', name: name ?? draftName?.trim() ?? '', authored: value === null ? null : authored };
    },
  });
  const form = useRef<HTMLFormElement>(null);

  const page = usePageTransaction();
  const setLocal = page?.setLocal;
  const guard = useNavigationGuard();
  const close = () => guard.guard(onClose);
  const value = unit.displayed;
  const identity = name ?? value.name?.trim() ?? '';
  const validationId = useId();
  const promptId = useId();
  const resourcesButton = useRef<HTMLButtonElement>(null);
  const advancedButton = useRef<HTMLButtonElement>(null);
  const [section, setSection] = useState<'profile' | 'capabilities' | 'advanced'>('profile');
  const [openedCapabilities, setOpenedCapabilities] = useState(false);
  const [openedAdvanced, setOpenedAdvanced] = useState(false);
  const invalid = creating && !/^[a-z][a-z0-9_-]{0,63}$/.test(identity);
  const duplicate = creating && !!identity && (
    source.agents.some(agent => agent.name === identity) ||
    extensionEntries(source, scope, 'agent').some(entry => entry.name === identity)
  );
  const nameError = duplicate ? tx('resources:subagents.duplicate')
    : invalid && value.name ? tx('resources:subagents.name-help') : undefined;
  const busy = unit.busy || unit.awaitingObservation;
  const restoring = scope === 'workspace' && !!unit.shadowed;
  const title = tx(creating ? 'resources:subagents.new' : 'resources:subagents.edit');
  const resources = tx('resources:subagents.editor.resources');
  const advanced = tx('resources:subagents.editor.advanced');
  const inherited = Object.values(value.inherit ?? {}).filter(Boolean).length;
  const navigate = (next: typeof section) => {
    setSection(next);
    if (next === 'advanced') setOpenedAdvanced(true);
    if (next === 'capabilities') setOpenedCapabilities(true);
    const trigger = section === 'advanced' ? advancedButton : resourcesButton;
    requestAnimationFrame(() => {
      if (next === 'profile') trigger.current?.focus();
      else {
        form.current?.focus();
        form.current?.scrollIntoView?.({ block: 'start' });
      }
    });
  };
  const formName = creating ? title : tx('settings:extension-detail.agent-value', { p0: name ?? '' });
  const canSubmit = editable && unit.admitted && !busy && !unit.reviewNeeded;
  const saveable = canSubmit && !invalid && !duplicate;
  const discardRef = useRef(unit.discard);
  discardRef.current = unit.discard;
  const closeRef = useRef(onClose);
  closeRef.current = onClose;

  useEffect(() => setLocal?.(
    false,
    undefined,
    creating ? () => { discardRef.current(); closeRef.current(); } : undefined,
    () => {
      if (!saveable || !form.current) return false;
      if (form.current.checkValidity()) return true;
      requestAnimationFrame(() => form.current?.reportValidity());
      return false;
    },
  ), [setLocal, creating, saveable]);

  const model = value.model ?? undefined;
  const modelChoices = [...new Set([...models, ...(model?.model ? [model.model] : [])])];
  const update = (changes: Partial<AgentDraft>) => unit.edit({ ...value, ...changes });
  const guidance = value.agents_md ?? {};
  const time = value.context?.time;
  const zone = time?.timezone ?? source.resolved?.agent?.context?.time?.timezone ?? 'UTC';
  const resourceScope = unit.definition === 'inherited' ? 'user' : scope;

  const footerLeading = (
    <>
      {unit.authoredPresent && (
        <span data-removal={restoring ? 'override-removal' : 'authored-removal'}>
          <ConfirmAction
            label={tx(restoring ? 'settings:bridge.use-global-default-value' : 'settings:bridge.remove-value', { p0: formName })}
            title={tx(restoring ? 'settings:bridge.use-the-global-default-for-value' : 'settings:bridge.remove-value-from-value-configuration', {
              p0: formName, p1: tx(scope === 'workspace' ? 'settings:extension-detail.workspace' : 'settings:extension-detail.user'),
            })}
            triggerText={tx(restoring ? 'settings:models.restore' : 'settings:copy.delete')}
            confirm={tx(restoring ? 'settings:bridge.use-global-default-value' : 'settings:bridge.remove-value', { p0: formName })}
            description={tx(restoring ? 'settings:forms.restore-help' : 'resources:subagents.delete-help')}
            settle={form}
            tone={restoring ? 'restore' : 'destructive'}
            disabled={!canSubmit}
            onConfirm={() => { if (canSubmit) unit.submit(true); }}
          />
        </span>
      )}
      {unit.reviewNeeded && (
        <Button size="sm" variant="outline" disabled={!editable || busy} onClick={unit.review}>
          {tx('settings:bridge.use-reviewed-revision')}
        </Button>
      )}
      {unit.override && (
        <Button
          type="button"
          variant="default"
          size="sm"
          aria-label={`${tx('settings:bridge.override')} ${formName} ${tx('settings:bridge.in-this-workspace')}`}
          disabled={!editable || busy}
          onClick={unit.override}
        >
          {tx('settings:forms.customize')}
        </Button>
      )}
    </>
  );

  const scopeControl = (
    <div className={subagentsCss.scope}>
      {creating && onScopeChange ? (
        <SettingsScopeMenu
          target={target}
          host={host}
          userLabel={tx('resources:scope.global')}
          onSelect={next => { unit.discard(); onScopeChange(next, value); }}
        />
      ) : (
        <span className={subagentsCss.scopeValue}>
          {unit.definition === 'inherited' || target.kind === 'user' ? tx('resources:scope.global') : target.displayName}
        </span>
      )}
    </div>
  );

  return (
    <SettingsPageShell
      className="w-full max-w-[656px] mx-auto"
      bodyDisabled={!editable || busy}
      breadcrumb={(
        <>
          {section === 'profile'
            ? <SettingsBackButton label={tx('resources:subagents.title')} onClick={close} />
            : <SettingsBackButton label={name ?? title} onClick={() => navigate('profile')} />}
          <div className="flex items-center gap-3">
            {section === 'profile' && (
              <IconPicker value={value.icon ?? ''} onChange={icon => update({ icon })}
                disabled={!editable || busy || !unit.writable} label={tx('resources:subagents.choose-icon')}
                onReset={() => update({ icon: undefined })}
                className={clsx(catalogCss.fileTile, subagentsCss.editorIcon)}>
                <AgentIcon className="text-primary" icon={value.icon} size={18} />
              </IconPicker>
            )}
            <h1 className="text-2xl font-semibold wrap-anywhere">
              {section === 'profile' ? name ?? title : section === 'advanced' ? advanced : resources}
            </h1>
          </div>
        </>
      )}
      toolbar={<div className="pt-10">{scopeControl}</div>}
      footer={<PageTransactionFooter cancelAlwaysEnabled={creating} leading={footerLeading} />}
    >
      <div className={subagentsCss.editor}>
        <UnitReset.Provider value={unit.resets}>
          <form
            ref={form}
            tabIndex={-1}
            aria-label={formName}
            aria-busy={busy}
            className={clsx(settingsContentCss.settings, subagentsCss.form)}
            data-definition={unit.definition}
            data-authored-value={unit.authoredPresent ? unit.unparsed ? 'unparsed' : 'parsed' : undefined}
            onSubmit={event => event.preventDefault()}
          >
            {(unit.definition === 'inherited' || unit.definition === 'overriding' || unit.unparsed) && <DefinitionNotice unit={unit} />}
            <SettingsNotice text={current?.source.diagnostic ?? undefined} />
            <div hidden={section !== 'profile'}>
              <fieldset className={subagentsCss.section} disabled={!unit.writable}>
                <div className={subagentsCss.identity}>
                  <div className="min-w-0">
                    <label className={subagentsCss.fieldLabel}>
                      {tx('resources:subagents.name')}
                      <Input
                        value={name ?? value.name ?? ''}
                        readOnly={!creating}
                        maxLength={64}
                        spellCheck={false}
                        aria-invalid={nameError ? true : undefined}
                        aria-describedby={nameError ? validationId : undefined}
                        onChange={event => update({ name: event.target.value })}
                      />
                    </label>
                    {nameError && <span id={validationId} className={subagentsCss.validation}>{nameError}</span>}
                  </div>
                  <Choice
                    label={tx('settings:models-page.model')}
                    value={model?.model ?? ''}
                    options={[['', tx('resources:subagents.inherit-model')], ...modelChoices.map(id => [id, id] as const)]}
                    onChange={id => {
                      const { profile: _profile, ...rest } = model ?? {};
                      update({ model: id ? { ...rest, model: id } : null });
                    }}
                  />
                  {model?.model && (
                    <ModelProfileChoice
                      label={tx('settings:models-page.profile')}
                      profile={model.profile}
                      profiles={profiles[model.model] ?? []}
                      onChange={profile => {
                        const { profile: _profile, ...rest } = model;
                        update({ model: profile ? { ...rest, profile } : rest });
                      }}
                    />
                  )}
                </div>
                <label className={subagentsCss.fieldLabel}>
                  {tx('resources:subagents.editor.when')}
                  <Input value={value.description ?? ''} onChange={event => update({ description: event.target.value })} />
                </label>
                <div className={subagentsCss.prompt}>
                  <label htmlFor={promptId} className={subagentsCss.fieldLabel}>{tx('resources:subagents.editor.instructions')}</label>
                  <Textarea id={promptId} rows={5} className="min-h-[120px]"
                    value={value.instructions ?? ''} onChange={event => update({ instructions: event.target.value })} />
                </div>
              </fieldset>
              <div className="mt-4">
                <Button ref={resourcesButton} type="button" variant="ghost" className={subagentsCss.link}
                  aria-label={resources} onClick={() => navigate('capabilities')}>
                  <WrenchIcon aria-hidden="true" />{resources}
                  <span className="ml-auto truncate text-muted-foreground">{tx('resources:subagents.editor.inherited', { count: inherited })}</span>
                  <ChevronRightIcon aria-hidden="true" />
                </Button>
                <Button ref={advancedButton} type="button" variant="ghost" className={subagentsCss.link}
                  aria-label={advanced} onClick={() => navigate('advanced')}>
                  <SlidersHorizontalIcon aria-hidden="true" />{advanced}
                  <span className="ml-auto truncate text-muted-foreground">{value.timeout_seconds
                    ? tx('resources:subagents.editor.seconds', { seconds: value.timeout_seconds })
                    : tx('resources:subagents.editor.timeout')}</span>
                  <ChevronRightIcon aria-hidden="true" />
                </Button>
              </div>
            </div>
            <div hidden={section !== 'capabilities'}>
              {openedCapabilities && <fieldset className={subagentsCss.fields} disabled={!unit.writable}>
                <AgentResources initialDraft={initialDraft} savedProfile={name} source={source} scope={resourceScope} value={value} change={update} client={client}
                  executionSession={executionSession} active={discover && section === 'capabilities'}
                  mcpCatalog={discover && unit.writable ? mcpCatalog : undefined} listingAuthority={listingAuthority}
                  openPermissions={openPermissions && ((server, owner) => guard.guard(() => openPermissions(server, owner)))}
                  disabled={!unit.writable || busy || !editable} />
                {name && <EffectiveTools inspection={source.prospective_resources?.agents[name]} mode={source.prospective_approval_mode} />}
                {name && client && <InstanceTools client={client} profile={name}
                  directory={source.target.kind === 'workspace' ? source.target.directory : undefined} />}
              </fieldset>}
            </div>
            <div hidden={section !== 'advanced'}>
              {openedAdvanced && <fieldset className={subagentsCss.section} disabled={!unit.writable} onInvalid={() => setSection('advanced')}>
                <fieldset className={subagentsCss.featureGroup}>
                  <legend className={subagentsCss.featureLegend}>{tx('settings:tools-page.context')}</legend>
                  <div className={subagentsCss.identity}>
                    <Choice label={tx('resources:subagents.editor.time')} value={time == null ? 'inherit' : time.enabled ? 'on' : 'off'}
                      options={[
                        ['inherit', tx('resources:subagents.grants.inherit')],
                        ['on', tx('resources:subagents.grants.on')],
                        ['off', tx('resources:subagents.grants.off')],
                      ]}
                      onChange={next => update({ context: next === 'inherit' ? undefined
                        : { time: next === 'on' ? { enabled: true, timezone: zone } : { enabled: false } } })} />
                    {time?.enabled && <Choice label={tx('resources:subagents.editor.zone')} value={time.timezone ?? 'UTC'}
                      options={[...new Set(['UTC', time.timezone ?? 'UTC', ...Intl.supportedValuesOf('timeZone')])].map(id => [id, id] as const)}
                      onChange={timezone => update({ context: { time: { enabled: true, timezone } } })} />}
                  </div>
                </fieldset>
                <div className={subagentsCss.settingRow}>
                  <span>{tx('resources:subagents.inject-guidance')}</span>
                  <Switch
                    aria-label={tx('resources:subagents.inject-guidance')}
                    checked={guidance.inherit ?? true}
                    onCheckedChange={inherit => update({ agents_md: { ...guidance, inherit } })}
                  />
                </div>
                {model && <AgentModelOptions value={model} change={next => update({ model: next })} models={models} profiles={profiles} />}
                <div className="max-w-[220px]">
                  <SecondsField profile label={tx('settings:extension-detail.child-timeout-seconds')} value={value.timeout_seconds}
                    change={seconds => update({ timeout_seconds: seconds || null })} />
                </div>
              </fieldset>}
            </div>
            <UnitOutcomeNotice title={formName} outcome={unit.outcome} />
            <SettingsNotice text={unit.reviewNeeded && unit.outcome.kind !== 'conflict' ? tx(unit.committed && !unit.draft ? 'settings:forms.committed-changed-elsewhere' : 'settings:forms.changed-elsewhere') : undefined} />
          </form>
        </UnitReset.Provider>
      </div>
    </SettingsPageShell>
  );
}
