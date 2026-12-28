/* Copyright (c) 2026 DeepSeek. MIT. Adapted resource controls; see PROVENANCE.md. */
import { useCallback, useId, useRef } from 'react';
import clsx from 'clsx';
import type { NamedAgentProfileDocument, SourceSettings } from '../../../../../protocol/app-server/v106';
import { useTranslation } from '../../../locale/react';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Textarea } from '@/components/ui/textarea';
import { SettingsBackButton, SettingsPageShell } from '../../../presentation/settings/SettingsPageShell';
import { settingsContentCss } from '../../../presentation/settings/settingsContentCss';
import { DefinitionNotice, PageTransactionFooter, UnitOutcomeNotice, UnitReset, usePageTransaction, useUnitEditing } from '../../settings/forms/bridge';
import { useNavigationGuard } from '../../settings/forms/guard';
import { ConfirmAction } from '../../settings/primitives/aria';
import { SettingsNotice } from '../../settings/SettingsFeedback';
import { SettingsScopeMenu } from '../../settings/SettingsScopeMenu';
import type { SettingsTarget } from '../../settings/projection';
import type { ProductHostWorkspaces } from '../../../../shared/workspaces/host';
import { extensionEntries } from '../shared/inventory';
import { subagentsCss } from './subagentsCss';
import { CapabilityEditor } from './Capabilities';

export type AgentDraft = NamedAgentProfileDocument & { filename?: string };

interface Props {
  source: SourceSettings; target: SettingsTarget; host?: ProductHostWorkspaces; name?: string;
  initialDraft?: AgentDraft; editable?: boolean;
  onScopeChange?: (target: SettingsTarget, draft: AgentDraft) => void;
  onClose: () => void;
}

export function AgentEditor({
  source, target, host, name, initialDraft, editable = true, onScopeChange, onClose,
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
    blank: initialDraft ?? { description: '', instructions: '' },
    revision: current?.source.revision ?? source.absent_resource_revision,
    mutation: value => {
      if (!value) return { kind: 'agent', name: name ?? '', authored: null };
      const { filename, ...authored } = value;
      return { kind: 'agent', name: name ?? filename ?? '', authored };
    },
  });
  const form = useRef<HTMLFormElement>(null);

  const page = usePageTransaction();
  const setLocal = page?.setLocal;
  const guard = useNavigationGuard();
  const close = () => guard.guard(onClose);
  const value = unit.displayed;
  const identity = name ?? value.filename ?? '';
  const validationId = useId();
  const promptId = useId();
  const invalid = creating && !/^[a-z][a-z0-9_-]{0,63}$/.test(identity);
  const duplicate = creating && !!identity && (
    source.builtin_agents.some(agent => agent.name === identity) ||
    source.agents.some(agent => agent.name === identity) ||
    extensionEntries(source, scope, 'agent').some(entry => entry.name === identity)
  );
  const nameError = duplicate ? tx('resources:subagents.duplicate')
    : invalid && value.filename ? tx('resources:subagents.name-help') : undefined;
  const busy = unit.busy || unit.awaitingObservation;
  const restoring = scope === 'workspace' && !!unit.shadowed;
  const title = tx(creating ? 'resources:subagents.new' : 'resources:subagents.edit');
  const formName = creating ? title : tx('settings:extension-detail.agent-value', { p0: name ?? '' });
  const canSubmit = editable && unit.admitted && !busy && !unit.reviewNeeded;
  const currentUnit = useRef(unit);
  currentUnit.current = unit;
  const closeRef = useRef(onClose);
  closeRef.current = onClose;
  const transferred = useRef(initialDraft);
  const registerForm = useCallback((element: HTMLFormElement | null) => {
    if (!element) return;
    form.current = element;
    // Bind a carried draft once to the destination's revision. A refresh must never reapply it.
    const draft = transferred.current;
    transferred.current = undefined;
    if (creating && draft && !currentUnit.current.draft &&
      (draft.filename || draft.name || draft.description || draft.instructions || draft.capabilities)) {
      currentUnit.current.edit(draft);
    }
    const unregister = setLocal?.(
      false,
      undefined,
      creating ? () => { currentUnit.current.discard(); closeRef.current(); } : undefined,
      () => {
        if (!canSubmit) return false;
        if (element.checkValidity()) return true;
        requestAnimationFrame(() => element.reportValidity());
        return false;
      },
    );
    return () => { form.current = null; unregister?.(); };
  }, [setLocal, creating, canSubmit]);

  const update = (changes: Partial<AgentDraft>) => unit.edit({ ...value, ...changes });
  const path = current?.source.path ?? (unit.definition === 'inherited'
    ? source.agents.find(agent => agent.scope === 'user' && agent.name === name)?.source.path : undefined);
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
          <SettingsBackButton label={tx('resources:subagents.title')} onClick={close} />
          <h1 className="text-2xl font-semibold wrap-anywhere">{name ?? title}</h1>
        </>
      )}
      toolbar={<div className="pt-10">{scopeControl}</div>}
      footer={<PageTransactionFooter cancelAlwaysEnabled={creating} leading={footerLeading} />}
    >
      <div className={subagentsCss.editor}>
        <UnitReset.Provider value={unit.resets}>
          <form
            ref={registerForm}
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
            <fieldset className={subagentsCss.section} disabled={!unit.writable}>
              <div className={subagentsCss.identity}>
                <div className="min-w-0">
                  <label className={subagentsCss.fieldLabel}>
                    {tx('resources:subagents.filename')}
                    <Input value={name ?? value.filename ?? ''} required readOnly={!creating}
                      ref={field => { field?.setCustomValidity(nameError ?? ''); }} maxLength={64} spellCheck={false} autoCapitalize="none" className="font-mono"
                      aria-invalid={nameError ? true : undefined} aria-describedby={nameError ? validationId : undefined}
                      onChange={event => update({ filename: event.target.value })} />
                  </label>
                  {nameError && <span id={validationId} className={subagentsCss.validation}>{nameError}</span>}
                </div>
                <label className={subagentsCss.fieldLabel}>
                  {tx('resources:subagents.display-name')}
                  <Input value={value.name ?? ''} onChange={event => update({ name: event.target.value || undefined })} />
                </label>
              </div>
              <code className="text-[13px] text-muted-foreground wrap-anywhere">{path ?? /* i18n-raw: native role path */ `.agents/agents/${identity || "…"}.md`}</code>
              <label className={subagentsCss.fieldLabel}>
                {tx('resources:subagents.editor.when')}
                <Input required pattern=".*\S.*" value={value.description} onChange={event => update({ description: event.target.value })} />
              </label>
              <div className={subagentsCss.prompt}>
                <label htmlFor={promptId} className={subagentsCss.fieldLabel}>{tx('resources:subagents.editor.instructions')}</label>
                <Textarea id={promptId} required rows={6}
                  ref={field => { field?.setCustomValidity(value.instructions.trim() ? '' : tx('resources:subagents.instructions-required')); }} className="min-h-[120px] font-mono text-[13px]"
                  value={value.instructions} onChange={event => update({ instructions: event.target.value })} />
              </div>
              <span className="text-sm text-muted-foreground">{tx('resources:subagents.inherit-model')}</span>
              <CapabilityEditor value={value.capabilities} disabled={!unit.writable || busy || !editable}
                change={capabilities => update({ capabilities })} />
            </fieldset>
            <UnitOutcomeNotice title={formName} outcome={unit.outcome} />
            <SettingsNotice text={unit.reviewNeeded && unit.outcome.kind !== 'conflict' ? tx(unit.committed && !unit.draft ? 'settings:forms.committed-changed-elsewhere' : 'settings:forms.changed-elsewhere') : undefined} />
          </form>
        </UnitReset.Provider>
      </div>
    </SettingsPageShell>
  );
}
