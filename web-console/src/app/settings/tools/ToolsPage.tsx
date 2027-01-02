import type { SourceSettings } from '../../../../../protocol/app-server/v109';
import { useTranslation } from '../../../locale/react';
import type { AppServerClient } from '../../../client/app-server';
import { InstanceTools } from './InstanceTools';
import { EffectiveTools } from './EffectiveTools';
import { SettingsPageShell } from '../../../presentation/settings/SettingsPageShell';
import { PageScopeToolbar, PageRefreshButton } from '../ScopeToolbar';
import { settingsContentCss } from '../../../presentation/settings/settingsContentCss';

export function ToolsPage({ client, bodyDisabled, source }: {
  client?: AppServerClient; bodyDisabled: boolean; source: SourceSettings;
}) {
  const tx = useTranslation();
  return <SettingsPageShell className={`${settingsContentCss.settings} ${settingsContentCss.page}`}
    title={tx('settings:tools-page.tools-amp-permissions')} bodyDisabled={bodyDisabled}
    toolbar={<><PageScopeToolbar /><PageRefreshButton /></>} footer={null}>
    <EffectiveTools inspection={source.prospective_resources?.main} mode={source.prospective_approval_mode} />
    {client && <InstanceTools client={client} directory={source.target.kind === 'workspace' ? source.target.directory : undefined} />}
  </SettingsPageShell>;
}
