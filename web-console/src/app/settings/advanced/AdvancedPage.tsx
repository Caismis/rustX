import { ContextFields } from '../tools/ChildToolFields';
import { useTranslation } from '../../../locale/react';
import { useCallback, useState, type ReactNode } from 'react';
import type {
  RuntimeLayer, SourceMutation, SourceScope, SourceSettings, SubagentsLayer,
  TimeoutLayer, ToolDeadlineLayer,
} from '../../../../../protocol/app-server/v105';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { PageTransactionFooter, UnitForm, usePageTransaction } from '../forms/bridge';
import { SecondsField, TextField } from '../forms/controls';
import { Choice } from '../primitives/aria';
import { reachableEnvironment } from '../projection';
import { useSettingsActor, useUnitTransaction } from '../machines/react';
import { AutoRepairSection } from './AutoRepair';
import { SettingsPageShell, SettingsGroup, SettingsRow } from '../../../presentation/settings/SettingsPageShell';
import { PageScopeToolbar, PageRefreshButton } from '../ScopeToolbar';
import { WorkspaceFollowGlobal } from '../WorkspaceFollowGlobal';
import { settingsContentCss } from '../../../presentation/settings/settingsContentCss';

/** User-adjustable runtime limits and environment values. Source revisions,
 * raw projections and process internals are not settings controls. */
export function AdvancedPage({
  source,
  config,
  closed,
  scope,
  busy,
  targetValid,
  repairFocused = false,
  inspection,
  repairPresented,
  openConnection,
  bodyDisabled = false,
}: {
  source: SourceSettings;
  scope: SourceScope;
  /** This scope's parsed `rustx.toml` and its exact revision, when it parses. */
  config?: { document: RuntimeLayer; revision: string };
  /** What stands in for the editors while it does not. */
  closed?: ReactNode;
  busy: boolean;
  targetValid: boolean;
  /** Opened at Auto Repair, from a repair notification's View details. */
  repairFocused?: boolean;
  /** The View details inspection awaiting these details, if any. */
  inspection?: unknown;
  /** Reports Auto Repair details presented from a current authoritative
   * read; absent while `source` is only stale presentation data. */
  repairPresented?: (receiptId: string) => void;
  /** Opens this owner's Connection view, when navigation admits it. */
  openConnection?: () => void;
  bodyDisabled?: boolean;
}) {
  const tx = useTranslation();
  const actor = useSettingsActor();
  return (
    <SettingsPageShell
      className={`${settingsContentCss.settings} ${settingsContentCss.page}`}
      title={tx('settings:advanced-page.advanced')}
      description={tx('settings:advanced-page.runtime-limits-environment-process-policy-and-the-native-diagnos')}
      bodyDisabled={bodyDisabled}
      toolbar={<><PageScopeToolbar /><PageRefreshButton /></>}
      footer={config && <PageTransactionFooter />}
    >
      {openConnection && (
        <SettingsGroup>
          <SettingsRow
            label={tx('settings:connection-settings.connection')}
            control={
              <Button variant="outline" size="sm" onClick={openConnection}>
                {tx('settings:connection-settings.connection')}
              </Button>
            }
          />
        </SettingsGroup>
      )}

      {config
        ? <AdvancedEditors source={source} scope={scope} document={config.document} revision={config.revision} />
        : closed}

      <SettingsGroup>
        <div className="flex flex-col gap-3 py-2">
          <AutoRepairSection
            receipt={scope === 'user' ? source.user_repair : source.workspace_repair}
            malformed={!config}
            focused={repairFocused}
            inspection={inspection}
            presented={repairPresented}
          />
          <div>
            <Button variant="outline" size="sm" disabled={busy || !targetValid} onClick={() => actor.send({ type: 'RECONCILE' })}>
              {tx('settings:advanced-page.rescan-configuration-files')}
            </Button>
          </div>
        </div>
      </SettingsGroup>
    </SettingsPageShell>
  );
}


function AdvancedEditors({ source, scope, document, revision }: {
  source: SourceSettings; scope: SourceScope; document: RuntimeLayer; revision: string;
}) {
  const tx = useTranslation();
  const setLocal = usePageTransaction()?.setLocal;
  const validateLimits = useCallback((limits: HTMLElement | null) => {
    if (!limits) return;
    return setLocal?.(false, undefined, undefined, () => {
      const invalid = limits.querySelector<HTMLInputElement>('input[inputmode="decimal"]:invalid');
      if (!invalid) return true;
      invalid.focus();
      return invalid.reportValidity();
    });
  }, [setLocal]);
  const [environment, setEnvironment] = useState('');
  const [selectedEnvironment, setSelectedEnvironment] = useState('');
  const [openedEnvironments, setOpenedEnvironments] = useState<readonly string[]>([]);
  const selectEnvironment = (name: string) => {
    setSelectedEnvironment(name);
    setOpenedEnvironments(current => current.includes(name) ? current : [...current, name]);
  };
  const resolved = source.resolved;
  const time = document.agent?.context?.time;

  const hasWorkspaceOverrides = scope === 'workspace' && (
    time != null || document.model_timeout_policy != null
    || document.tool_deadline_policy != null
    || document.subagents != null
    || (document.environment?.length ?? 0) > 0
  );
  const workspaceRemovals: SourceMutation[] = scope === 'workspace' ? [
    ...(time != null ? [{ kind: 'config', mutation: { unit: 'time', authored: null } } as const] : []),
    ...(document.model_timeout_policy != null ? [{ kind: 'config', mutation: { unit: 'model_timeout', authored: null } } as const] : []),
    ...(document.tool_deadline_policy != null ? [{ kind: 'config', mutation: { unit: 'tool_deadline', authored: null } } as const] : []),
    ...(document.subagents != null ? [{ kind: 'config', mutation: { unit: 'capacity', authored: null } } as const] : []),
    ...(document.environment ?? []).map(name => ({ kind: 'config', mutation: { unit: 'environment', name, authored: null } } as const)),
  ] : [];

  return (
    <WorkspaceFollowGlobal scope={scope} hasOverrides={hasWorkspaceOverrides} authoredRemovals={workspaceRemovals} units={['time', 'model_timeout', 'tool_deadline', 'capacity', 'environment']}>

      <SettingsGroup title={tx('settings:tools-page.context')}>
        <UnitForm<NonNullable<typeof time>> title={tx('settings:tools-page.context')} legendHidden authored={time ?? undefined}
          blank={{}} revision={revision} mutation={authored => ({ kind: 'config', mutation: { unit: 'time', authored } })}>
          {(value, change) => <ContextFields value={{ time: value }} change={next => change(next.time ?? {})} />}
        </UnitForm>
      </SettingsGroup>
      <SettingsGroup ref={validateLimits} title={tx('settings:advanced-page.context-and-runtime-limits')}>
        <UnitForm<TimeoutLayer>
          title={tx('settings:advanced-page.model-timeout')}
          authored={document.model_timeout_policy ?? undefined}
          blank={{}}
          revision={revision}
          mutation={authored => ({ kind: 'config', mutation: { unit: 'model_timeout', authored } })}
        >
          {(value, change) => (
            <div className={settingsContentCss.grid}>
              {(['response_start_timeout_seconds', 'stream_idle_timeout_seconds'] as const).map(key => (
                <SecondsField
                  key={key}
                  label={tx(key === 'response_start_timeout_seconds' ? 'settings:advanced.response-timeout' : 'settings:advanced.stream-timeout')}
                  value={value[key]}
                  change={next => change({ ...value, [key]: next || null })}
                />
              ))}
            </div>
          )}
        </UnitForm>

        <UnitForm<ToolDeadlineLayer>
          title={tx('settings:advanced-page.tool-deadline')}
          authored={document.tool_deadline_policy ?? undefined}
          blank={{}}
          revision={revision}
          mutation={authored => ({ kind: 'config', mutation: { unit: 'tool_deadline', authored } })}
        >
          {(value, change) => (
            <div className={settingsContentCss.grid}>
              <SecondsField
                label={tx('settings:advanced-page.hard-deadline-seconds')}
                value={value.hard_deadline_seconds}
                change={hard_deadline_seconds => change({ ...value, hard_deadline_seconds: hard_deadline_seconds || null })}
              />
              <Choice
                label={tx('settings:advanced-page.idle-liveness')}
                value={value.idle_liveness_seconds?.mode ?? ''}
                options={[['', tx('settings:copy.domain-default')], ['disabled', tx('settings:copy.disabled')], ['window', tx('settings:copy.idle-window')]]}
                onChange={mode => change({ ...value, idle_liveness_seconds: mode === 'window' ? { mode: 'window', seconds: '30' } : mode === 'disabled' ? { mode: 'disabled' } : null })}
              />
              {value.idle_liveness_seconds?.mode === 'window' && (
                <SecondsField
                  required label={tx('settings:advanced-page.idle-window-seconds')}
                  value={value.idle_liveness_seconds.seconds}
                  change={seconds => change({ ...value, idle_liveness_seconds: { mode: 'window', seconds } })}
                />
              )}
            </div>
          )}
        </UnitForm>

        <UnitForm<SubagentsLayer>
          title={tx('settings:advanced-page.child-capacity')}
          authored={document.subagents ?? undefined}
          blank={{}}
          revision={revision}
          mutation={authored => ({ kind: 'config', mutation: { unit: 'capacity', authored } })}
        >
          {(value, change) => (
            <label className="flex flex-col gap-1.5 min-w-0 text-[13px] font-medium text-foreground">
              {tx('settings:advanced-page.maximum-concurrent-children')}
              <Input
                type="number"
                min="1"
                value={value.max_concurrent ?? ''}
                onChange={event => change({ max_concurrent: event.target.value ? Number(event.target.value) : null })}
              />
            </label>
          )}
        </UnitForm>
      </SettingsGroup>

      <SettingsGroup title={tx('settings:advanced-page.environment')}>
        <div className="flex flex-col gap-3 py-2">
          <div className="flex flex-wrap items-end gap-2.5">
            <div className="flex-1 min-w-[200px]">
              <TextField label={tx('settings:advanced-page.environment-variable-identity')} value={environment} change={setEnvironment} />
            </div>
            <Button size="sm" variant="outline" disabled={!environment} onClick={() => selectEnvironment(environment)}>
              {tx('settings:advanced-page.edit-environment-variable')}
            </Button>
          </div>
          {!!reachableEnvironment(scope, document.environment, resolved?.environment).length && (
            <ul className="m-0 p-0 list-none flex flex-wrap gap-1.5">
              {reachableEnvironment(scope, document.environment, resolved?.environment).map(name => (
                <li key={name}>
                  <Button variant="secondary" size="sm" onClick={() => selectEnvironment(name)}>{name}</Button>
                </li>
              ))}
            </ul>
          )}
        </div>
        {openedEnvironments.map(name => (
          <EnvironmentEditor key={name} name={name} selected={name === selectedEnvironment}
            authored={document.environment?.includes(name) ? '' : undefined} revision={revision} />
        ))}
      </SettingsGroup>
    </WorkspaceFollowGlobal>
  );
}

function EnvironmentEditor({ name, selected, authored, revision }: {
  name: string; selected: boolean; authored: string | undefined; revision: string;
}) {
  const tx = useTranslation();
  const actor = useSettingsActor();
  const mutation = (value: string | null): SourceMutation => ({ kind: 'config', mutation: { unit: 'environment', name, authored: value } });
  const staged = useUnitTransaction(actor, JSON.stringify(mutation(null)))?.context.draft !== undefined;
  if (!selected && !staged) return null;
  return (
    <UnitForm<string>
      title={tx('settings:advanced-page.environment-value', { p0: name })}
      authored={authored}
      blank=""
      revision={revision}
      redacted
      mutation={mutation}
    >
      {(value, change) => (
        <TextField label={tx('settings:advanced-page.literal-tool-environment-value')} secret value={value} change={change} />
      )}
    </UnitForm>
  );
}
