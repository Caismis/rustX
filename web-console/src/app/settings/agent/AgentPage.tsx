import type { ReactNode } from 'react';
import { useTranslation } from '../../../locale/react';
import type { AgentProjectInstructionsDocument, RuntimeLayer, SourceMutation, SourceScope, SourceSettings } from '../../../../../protocol/app-server/v104';
import { ContextFields } from '../tools/ChildToolFields';
import { Toggle } from '../primitives/aria';
import { Textarea } from '@/components/ui/textarea';
import { PageTransactionFooter, UnitForm } from '../forms/bridge';
import { SettingsNotice } from '../SettingsFeedback';
import { SettingsPageShell, SettingsGroup } from '../../../presentation/settings/SettingsPageShell';
import { PageScopeToolbar, PageRefreshButton } from '../ScopeToolbar';
import { WorkspaceFollowGlobal } from '../WorkspaceFollowGlobal';
import { settingsContentCss } from '../../../presentation/settings/settingsContentCss';

/** The Agent product page: the AGENTS.md instruction document and the
 * project-guidance inherit switch. Both stage into the shared page
 * transaction; the footer is the only commit. */
export function AgentPage({ scope = 'user', config, globalGuidance, closed, bodyDisabled = false }: {
  scope?: SourceScope;
  config?: { document: RuntimeLayer; revision: string } | undefined;
  globalGuidance?: SourceSettings['global_guidance'];
  /** What stands in for the closed semantic units while `rustx.toml` cannot
   * be authored (malformed) — the notice and the repair form. */
  closed?: ReactNode;
  bodyDisabled?: boolean;
}) {
  const tx = useTranslation();
  const instructions = tx('settings:agent-page.global-instructions');
  const hasGuidance = scope === 'workspace' && config?.document.agent?.agents_md != null;
  const workspaceRemovals: SourceMutation[]  = hasGuidance
    ? [{ kind: 'config', mutation: { unit: 'project_guidance', authored: null } }]
    : [];

  const time = config?.document.agent?.context?.time;
  if (scope === 'workspace' && time != null) workspaceRemovals.push({ kind: 'config', mutation: { unit: 'time', authored: null } });
  return (
    <SettingsPageShell
      className={`${settingsContentCss.settings} ${settingsContentCss.page}`}
      title={tx('settings:agent-page.agent')}
      bodyDisabled={bodyDisabled}
      toolbar={<><PageScopeToolbar /><PageRefreshButton /></>}
      footer={<PageTransactionFooter />}
    >
      {globalGuidance && (
        <SettingsGroup title={instructions} description={<code className="font-mono text-xs text-muted-foreground wrap-anywhere">{globalGuidance.path}</code>}>
          <UnitForm<string>
            title={instructions}
            legendHidden
            authored={globalGuidance.authored ?? undefined}
            blank=""
            revision={globalGuidance.revision}
            removable={false}
            mutation={value => ({ kind: 'global_guidance', document: value ?? '' })}
          >
            {(value, change) => (
              <div className="grid gap-2">
                <Textarea
                  className="min-h-[180px]"
                  aria-label={instructions}
                  value={value}
                  disabled={!!globalGuidance.diagnostic}
                  onChange={event => change(event.target.value)}
                />
                <SettingsNotice text={globalGuidance.diagnostic ? tx('settings:agent-page.instructions-unreadable') : undefined} />
              </div>
            )}
          </UnitForm>
        </SettingsGroup>
      )}

      {!config && closed}

      {config && (
        <WorkspaceFollowGlobal scope={scope} hasOverrides={workspaceRemovals.length > 0} authoredRemovals={workspaceRemovals} units={['project_guidance', 'time']}>
          <SettingsGroup
            title={tx('settings:agent-page.project-guidance')}
            description={tx('settings:agent-page.automatic-guidance-description')}
          >
            <UnitForm<AgentProjectInstructionsDocument>
              title={tx('settings:agent-page.project-guidance')}
              legendHidden
              authored={config.document.agent?.agents_md ?? undefined}
              blank={{}}
              revision={config.revision}
              mutation={authored => ({ kind: 'config', mutation: { unit: 'project_guidance', authored } })}
            >
              {(value, change) => (
                <Toggle label={tx('settings:agent-page.automatic-guidance')}
                  checked={value.inherit ?? true} onChange={inherit => change({ inherit })} />
              )}
            </UnitForm>
          </SettingsGroup>
          <SettingsGroup title={tx('settings:tools-page.context')}>
            <UnitForm<NonNullable<typeof time>> title={tx('settings:tools-page.context')} legendHidden authored={time ?? undefined}
              blank={{}} revision={config.revision} mutation={authored => ({ kind: 'config', mutation: { unit: 'time', authored } })}>
              {(value, change) => <ContextFields value={{ time: value }} change={next => change(next.time ?? {})} />}
            </UnitForm>
          </SettingsGroup>
        </WorkspaceFollowGlobal>
      )}
    </SettingsPageShell>
  );
}
