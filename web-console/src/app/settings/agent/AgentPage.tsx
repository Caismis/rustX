import type { ReactNode } from 'react';
import { useTranslation } from '../../../locale/react';
import type { ExecutionPermissionMode, RuntimeLayer, SourceScope, SourceSettings } from '../../../../../protocol/app-server/v107';
import { Choice } from '../primitives/aria';
import { Textarea } from '@/components/ui/textarea';
import { PageTransactionFooter, UnitForm } from '../forms/bridge';
import { SettingsNotice } from '../SettingsFeedback';
import { SettingsPageShell, SettingsGroup } from '../../../presentation/settings/SettingsPageShell';
import { PageScopeToolbar, PageRefreshButton } from '../ScopeToolbar';
import { DefaultModel, type ModelProfiles } from '../models/ModelsPage';
import { settingsContentCss } from '../../../presentation/settings/settingsContentCss';

function SourcePath({ path }: { path: string }) {
  return <code className="font-mono text-xs text-muted-foreground wrap-anywhere">{path}</code>;
}

export function AgentPage({ scope, config, source, models, profiles, closed, bodyDisabled = false }: {
  scope: SourceScope;
  config?: { document: RuntimeLayer; revision: string; path: string };
  source: SourceSettings;
  models: string[];
  profiles: ModelProfiles;
  closed?: ReactNode;
  bodyDisabled?: boolean;
}) {
  const tx = useTranslation();
  const workspace = scope === 'workspace';
  const personal = source.global_guidance;
  const file = workspace ? source.workspace_guidance : personal;
  const instructions = tx(workspace ? 'settings:agent-page.workspace-instructions' : 'settings:agent-page.global-instructions');
  const modes = {
    plan: tx('settings:copy.plan'),
    automatic: tx('settings:copy.automatic'),
    full_access: tx('settings:copy.full-access'),
  };
  const effective = source.prospective_approval_mode;
  const restricted = workspace && config?.document.approval_mode && config.document.approval_mode !== effective;
  const permission = tx('settings:agent-page.permission-mode');
  return (
    <SettingsPageShell
      className={`${settingsContentCss.settings} ${settingsContentCss.page}`}
      title={tx('settings:agent-page.agent')}
      description={config && <SourcePath path={config.path} />}
      bodyDisabled={bodyDisabled}
      toolbar={<><PageScopeToolbar /><PageRefreshButton /></>}
      footer={<PageTransactionFooter />}
    >
      {config && <>
        <DefaultModel source={source} scope={scope} revision={config.revision} models={models} profiles={profiles} />
        <SettingsGroup title={permission}>
          {restricted && effective && <SettingsNotice text={tx('settings:agent-page.permission-limit', { p0: modes[effective] })} />}
          <UnitForm<ExecutionPermissionMode> title={permission} legendHidden authored={config.document.approval_mode ?? undefined}
            blank={source.prospective_approval_mode ?? 'plan'} revision={config.revision}
            mutation={authored => ({ kind: 'config', mutation: { unit: 'approval', authored } })}>
            {(value, change) => <Choice hideLabel label={permission} value={value}
              options={[['plan', modes.plan], ['automatic', modes.automatic], ['full_access', modes.full_access]]} onChange={change} />}
          </UnitForm>
        </SettingsGroup>
      </>}
      {workspace && personal && (personal.authored != null || personal.diagnostic) && (
        <SettingsGroup title={tx('settings:agent-page.global-instructions')} description={<SourcePath path={personal.path} />}>
          {personal.diagnostic ? <SettingsNotice text={personal.diagnostic} />
            : <pre className="max-h-48 overflow-auto whitespace-pre-wrap wrap-anywhere font-mono text-[13px]">{personal.authored}</pre>}
        </SettingsGroup>
      )}
      {file && (
        <SettingsGroup title={instructions} description={<SourcePath path={file.path} />}>
          <UnitForm<string> title={instructions} legendHidden authored={file.authored ?? undefined} blank="" revision={file.revision}
            removable={workspace && !file.diagnostic}
            removalNotice={tx('settings:agent-page.restore-instructions')}
            mutation={value => workspace ? { kind: 'workspace_guidance', document: value } : { kind: 'global_guidance', document: value ?? '' }}>
            {(value, change) => (
              <div className="grid gap-2">
                <Textarea className="min-h-[180px]" aria-label={instructions} value={value}
                  disabled={!!file.diagnostic} onChange={event => change(event.target.value)} />
                <SettingsNotice text={file.diagnostic ?? undefined} />
              </div>
            )}
          </UnitForm>
        </SettingsGroup>
      )}
      {!config && closed}
    </SettingsPageShell>
  );
}
