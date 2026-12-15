import { SettingsNotice } from '../SettingsFeedback';
import { useTranslation } from '../../../locale/react';
import { useState } from 'react';
import type {
  ExecutionPermissionMode as ApprovalMode,
  RuntimeLayer, SourceMutation, SourceScope, SourceSettings, ToolSelectionDocument,
} from '../../../../../protocol/app-server/v93';
import { Button } from '@/components/ui/button';
import { BuiltinFields, DerivedFields, ModeField } from './ToolFields';
import type { AppServerClient } from '../../../client/app-server';
import { InstanceTools } from './InstanceTools';
import { EffectiveTools } from './EffectiveTools';
import { PageTransactionFooter, UnitForm } from '../forms/bridge';
import { TextField } from '../forms/controls';
import { AvailabilityDetail } from '../../resources/shared/AvailabilityDetail';
import { Choice } from '../primitives/aria';
import { reachableIdentities, sourceView } from '../projection';
import { SettingsPageShell, SettingsGroup } from '../../../presentation/settings/SettingsPageShell';
import { PageScopeToolbar, PageRefreshButton } from '../ScopeToolbar';
import { WorkspaceFollowGlobal } from '../WorkspaceFollowGlobal';
import { settingsContentCss } from '../../../presentation/settings/settingsContentCss';

/** The Tools & Permissions product page. */
export function ToolsPage({ source, document, scope, revision, client, openExtensions, bodyDisabled = false }: {
  source: SourceSettings; document: RuntimeLayer; scope: SourceScope; revision: string;
  bodyDisabled?: boolean; client?: AppServerClient; openExtensions?: () => void;
}) {
  const tx = useTranslation();
  const resolved = source.resolved;
  const agent = document.agent;
  const [source_, setSource] = useState('');
  const [added, setAdded] = useState<string[]>([]);
  const authoredSources = agent?.tools?.sources ?? {};
  const sources = [...new Set([...reachableIdentities(scope, authoredSources, resolved?.agent?.tools?.sources), ...added])].filter(id => id.startsWith('python:'));
  const workspaceRemovals: SourceMutation[] = scope === 'workspace' ? [
    ...(document.approval_mode != null ? [{ kind: 'config', mutation: { unit: 'approval', authored: null } } as const] : []),
    ...(agent?.tools?.codemode != null ? [{ kind: 'config', mutation: { unit: 'code_mode', authored: null } } as const] : []),
    ...(agent?.tools?.derived != null ? [{ kind: 'config', mutation: { unit: 'derived_tools', authored: null } } as const] : []),
    ...(agent?.tools?.builtin != null ? [{ kind: 'config', mutation: { unit: 'native_tools', authored: null } } as const] : []),
    // Only the sources this page owns (python:*); other grant kinds keep
    // their authored selections when this page follows global again.
    ...Object.keys(authoredSources).filter(id => id.startsWith('python:')).map(id => ({ kind: 'config', mutation: { unit: 'source_tools', id, authored: null } } as const)),
  ] : [];
  const scopeNotice = sourceView(source, scope) === undefined ? tx('settings:tools-page.this-scope-has-no-source-view') : undefined;

  return (
    <SettingsPageShell
      className={`${settingsContentCss.settings} ${settingsContentCss.page}`}
      title={tx('settings:tools-page.tools-amp-permissions')}
      bodyDisabled={bodyDisabled}
      toolbar={<><PageScopeToolbar /><PageRefreshButton /></>}
      footer={<PageTransactionFooter />}
    >
      <WorkspaceFollowGlobal scope={scope} hasOverrides={workspaceRemovals.length > 0} authoredRemovals={workspaceRemovals} units={['approval', 'code_mode', 'native_tools', 'derived_tools', 'source_tools']}>
        <SettingsGroup title={tx('settings:tools-page.approval-mode')}>
          <UnitForm<ApprovalMode>
            title={tx('settings:tools-page.approval-mode')}
            legendHidden
            authored={document.approval_mode ?? undefined}
            blank="plan"
            revision={revision}
            mutation={authored => ({ kind: 'config', mutation: { unit: 'approval', authored } })}
          >
            {(value, change) => (
              <Choice
                hideLabel
                label={tx('settings:tools-page.approval-mode')}
                value={value}
                options={[['plan', tx('settings:copy.plan')], ['automatic', tx('settings:copy.automatic')], ['full_access', tx('settings:copy.full-access')]]}
                onChange={change}
              />
            )}
          </UnitForm>
        </SettingsGroup>

        <SettingsGroup title={tx('resources:source-policy.code_mode')}>
          <UnitForm<NonNullable<ToolSelectionDocument['codemode']>> legendHidden
            title={tx('resources:source-policy.code_mode')} authored={agent?.tools?.codemode ?? undefined} blank="on" revision={revision}
            mutation={authored => ({ kind: 'config', mutation: { unit: 'code_mode', authored } })}>
            {(value, change) => <ModeField value={value} change={change} />}
          </UnitForm>
        </SettingsGroup>

        <SettingsGroup title={tx('settings:extension-detail.native-tools')}>
          <UnitForm<NonNullable<ToolSelectionDocument['builtin']>>
            title={tx('settings:extension-detail.native-tools')}
            legendHidden
            authored={agent?.tools?.builtin ?? undefined}
            blank={{}}
            revision={revision}
            mutation={authored => ({ kind: 'config', mutation: { unit: 'native_tools', authored } })}
          >
            {(value, change) => <BuiltinFields value={value} change={change} />}
          </UnitForm>
        </SettingsGroup>

        <SettingsGroup title={tx('settings:tools-page.derived')}>
          <UnitForm<NonNullable<ToolSelectionDocument['derived']>> legendHidden
            title={tx('settings:tools-page.derived')} authored={agent?.tools?.derived ?? undefined} blank={{}} revision={revision}
            inherited={() => undefined}
            mutation={authored => ({ kind: 'config', mutation: { unit: 'derived_tools', authored } })}>
            {(value, change) => <DerivedFields value={value} change={change}
              inherited={scope === 'workspace' ? source.user.authored?.agent?.tools?.derived ?? undefined : undefined} />}
          </UnitForm>
        </SettingsGroup>

        <SettingsGroup title={tx('settings:tools-page.tool-sources')}>
          {sources.map(id => (
            <AvailabilityDetail key={id} source={source} scope={scope} revision={revision} family="managed_python" name={id.slice('python:'.length)} />
          ))}
          <div className="flex flex-wrap items-end gap-2.5 py-2">
            <div className="flex-1 min-w-[200px]">
              <TextField label={tx('settings:tools-page.source-identity')} value={source_} change={setSource} />
            </div>
            <Button size="sm" variant="outline" disabled={!source_} onClick={() => { setAdded(current => [...current, `python:${source_}`]); setSource(''); }}>
              {tx('settings:tools-page.add-source-selection')}
            </Button>
          </div>
          {scopeNotice && <div className="pt-1 empty:hidden"><SettingsNotice text={scopeNotice} /></div>}
        </SettingsGroup>
      </WorkspaceFollowGlobal>
      {openExtensions && <Button type="button" size="sm" variant="outline" onClick={openExtensions}>{tx('settings:native-extensions.native-extensions')}</Button>}
      <EffectiveTools inspection={source.prospective_resources?.main} mode={source.prospective_approval_mode} />
      {client && <InstanceTools client={client} directory={source.target.kind === 'workspace' ? source.target.directory : undefined} />}
    </SettingsPageShell>
  );
}
