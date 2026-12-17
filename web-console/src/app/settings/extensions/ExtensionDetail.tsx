import { SettingsNotice } from '../SettingsFeedback';
/* Copyright (c) 2026 DeepSeek. MIT. Adapted resource controls; see PROVENANCE.md. */
import { useTranslation } from '../../../locale/react';
import type { SourceScope, SourceSettings } from '../../../../../protocol/app-server/v98';
import { Button } from '@/components/ui/button';
import type { PageFocus } from '../machines/navigation';
import { extensionEntries } from '../../resources/shared/inventory';
import { SettingsBackButton, SettingsPageShell, SettingsGroup } from '../../../presentation/settings/SettingsPageShell';
import { settingsContentCss } from '../../../presentation/settings/settingsContentCss';

export function ExtensionDetail({ source, scope, revision, name, configure, onFocus, bodyDisabled = false }: {
  source: SourceSettings; scope: SourceScope; revision?: string; name: string;
  configure: (name: string) => void;
  onFocus: (focus?: PageFocus['extensions']) => void;
  bodyDisabled?: boolean;
}) {
  const tx = useTranslation();
  const entry = extensionEntries(source, scope, 'managed_python').find(row => row.name === name);
  return (
    <SettingsPageShell
      className={`${settingsContentCss.settings} ${settingsContentCss.page}`}
      title={name}
      bodyDisabled={bodyDisabled}
      breadcrumb={
        <SettingsBackButton
          label={tx('settings:extension-detail.extensions')}
          current={name}
          onClick={() => onFocus(undefined)}
        />
      }
    >
      <SettingsGroup title={name} description={entry?.path ? <code className="font-mono text-xs text-muted-foreground wrap-anywhere">{entry.path}</code> : undefined}>
        <div className="flex flex-col gap-3 py-2">
          <p className="m-0 text-sm text-muted-foreground">{tx('settings:extensions.manage-files')}</p>
          <SettingsNotice text={entry?.diagnostics[0] ?? (source.prospective_resources?.sources[`python:${name}`]?.status === 'unavailable' ? tx('settings:extensions.unavailable') : undefined)} />
          <Button id={`configure-python:${name}`} disabled={revision === undefined} size="sm" variant="outline" onClick={() => configure(`python:${name}`)}>{tx('settings:tools-page.configure')}</Button>
        </div>
      </SettingsGroup>
    </SettingsPageShell>
  );
}
