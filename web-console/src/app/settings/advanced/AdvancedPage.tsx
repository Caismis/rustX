import { useTranslation } from '../../../locale/react';
import { useState, type ReactNode } from 'react';
import type {
  RuntimeLayer, SourceMutation, SourceScope, SourceSettings, SubagentsLayer,
  TimeoutLayer, ToolDeadlineLayer,
} from '../../../../../protocol/app-server/v89';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { UnitForm } from '../forms/bridge';
import { TextField } from '../forms/controls';
import { Choice } from '../primitives/aria';
import { reachableEnvironment } from '../projection';
import { useSettingsActor } from '../machines/react';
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
    >
      {openConnection && (
        <SettingsGroup title={tx('settings:connection-settings.connection')}>
          <SettingsRow
            label={tx('settings:connection-settings.connection')}
            description={tx('settings:connection-settings.connection-settings')}
            control={
              <Button variant="outline" size="coss-sm" onClick={openConnection}>
                {tx('settings:connection-settings.connection')}
              </Button>
            }
          />
        </SettingsGroup>
      )}

      {config
        ? <AdvancedEditors source={source} scope={scope} document={config.document} revision={config.revision} />
        : closed}

      <SettingsGroup title={tx('settings:advanced-page.advanced')}>
        <div className="flex flex-col gap-3 py-2">
          <AutoRepairSection
            receipt={scope === 'user' ? source.user_repair : source.workspace_repair}
            malformed={!config}
            focused={repairFocused}
            inspection={inspection}
            presented={repairPresented}
          />
          <div>
            <Button variant="outline" size="coss-sm" disabled={busy || !targetValid} onClick={() => actor.send({ type: 'RECONCILE' })}>
              {tx('settings:advanced-page.rescan-configuration-files')}
            </Button>
          </div>
        </div>
      </SettingsGroup>
    </SettingsPageShell>
  );
}


/** Explicit token cap editing keeps the empty intermediate string local:
 * an incomplete edit authors nothing, while a valid positive integer commits
 * through the surrounding immediate unit. */

/** The semantic-unit editors of this scope's parsed `rustx.toml`. */
function AdvancedEditors({ source, scope, document, revision }: {
  source: SourceSettings; scope: SourceScope; document: RuntimeLayer; revision: string;
}) {
  const tx = useTranslation();
  const [environment, setEnvironment] = useState('');
  const [selectedEnvironment, selectEnvironment] = useState('');
  const resolved = source.resolved;

  const hasWorkspaceOverrides = scope === 'workspace' && (
    document.model_timeout_policy != null
    || document.tool_deadline_policy != null
    || document.subagents != null
    || (document.environment?.length ?? 0) > 0
  );
  const workspaceRemovals: SourceMutation[] = scope === 'workspace' ? [
    ...(document.model_timeout_policy != null ? [{ kind: 'config', mutation: { unit: 'model_timeout', authored: null } } as const] : []),
    ...(document.tool_deadline_policy != null ? [{ kind: 'config', mutation: { unit: 'tool_deadline', authored: null } } as const] : []),
    ...(document.subagents != null ? [{ kind: 'config', mutation: { unit: 'capacity', authored: null } } as const] : []),
    ...(document.environment ?? []).map(name => ({ kind: 'config', mutation: { unit: 'environment', name, authored: null } } as const)),
  ] : [];

  return (
    <WorkspaceFollowGlobal scope={scope} hasOverrides={hasWorkspaceOverrides} authoredRemovals={workspaceRemovals} units={['model_timeout', 'tool_deadline', 'capacity', 'environment']}>

      <SettingsGroup title={tx('settings:advanced-page.context-and-runtime-limits')}>
        <UnitForm<TimeoutLayer> immediate
          title={tx('settings:advanced-page.model-timeout')}
          authored={document.model_timeout_policy ?? undefined}
          blank={{}}
          revision={revision}
          mutation={authored => ({ kind: 'config', mutation: { unit: 'model_timeout', authored } })}
        >
          {(value, change) => (
            <div className={settingsContentCss.grid}>
              {(['response_start_timeout_ms', 'stream_idle_timeout_ms'] as const).map(key => (
                <TextField
                  key={key}
                  label={tx(key === 'response_start_timeout_ms' ? 'settings:advanced.response-timeout' : 'settings:advanced.stream-timeout')}
                  value={value[key]}
                  change={next => change({ ...value, [key]: next || null })}
                />
              ))}
            </div>
          )}
        </UnitForm>

        <UnitForm<ToolDeadlineLayer> immediate
          title={tx('settings:advanced-page.tool-deadline')}
          authored={document.tool_deadline_policy ?? undefined}
          blank={{}}
          revision={revision}
          mutation={authored => ({ kind: 'config', mutation: { unit: 'tool_deadline', authored } })}
        >
          {(value, change) => (
            <div className={settingsContentCss.grid}>
              <TextField
                label={tx('settings:advanced-page.hard-deadline-ms')}
                value={value.hard_deadline_ms}
                change={hard_deadline_ms => change({ ...value, hard_deadline_ms: hard_deadline_ms || null })}
              />
              <Choice
                label={tx('settings:advanced-page.idle-liveness')}
                value={value.idle_liveness_ms?.mode ?? ''}
                options={[['', tx('settings:copy.domain-default')], ['disabled', tx('settings:copy.disabled')], ['window', tx('settings:copy.idle-window')]]}
                onChange={mode => change({ ...value, idle_liveness_ms: mode === 'window' ? { mode: 'window', milliseconds: '30000' } : mode === 'disabled' ? { mode: 'disabled' } : null })}
              />
              {value.idle_liveness_ms?.mode === 'window' && (
                <TextField
                  label={tx('settings:advanced-page.idle-window-ms')}
                  value={value.idle_liveness_ms.milliseconds}
                  change={milliseconds => change({ ...value, idle_liveness_ms: { mode: 'window', milliseconds } })}
                />
              )}
            </div>
          )}
        </UnitForm>

        <UnitForm<SubagentsLayer> immediate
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
            <Button size="coss-sm" variant="outline" disabled={!environment} onClick={() => selectEnvironment(environment)}>
              {tx('settings:advanced-page.edit-environment-variable')}
            </Button>
          </div>
          {!!reachableEnvironment(scope, document.environment, resolved?.environment).length && (
            <ul className="m-0 p-0 list-none flex flex-wrap gap-1.5">
              {reachableEnvironment(scope, document.environment, resolved?.environment).map(name => (
                <li key={name}>
                  <Button variant="secondary" size="coss-sm" onClick={() => selectEnvironment(name)}>{name}</Button>
                </li>
              ))}
            </ul>
          )}
        </div>
        {selectedEnvironment && (
          <UnitForm<string> immediate
            key={selectedEnvironment}
            title={tx('settings:advanced-page.environment-value', { p0: selectedEnvironment })}
            authored={document.environment?.includes(selectedEnvironment) ? '' : undefined}
            blank=""
            revision={revision}
            redacted
            mutation={authored => ({ kind: 'config', mutation: { unit: 'environment', name: selectedEnvironment, authored } })}
          >
            {(value, change) => (
              <TextField label={tx('settings:advanced-page.literal-tool-environment-value')} secret value={value} change={change} />
            )}
          </UnitForm>
        )}
      </SettingsGroup>
    </WorkspaceFollowGlobal>
  );
}
