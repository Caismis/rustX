import { useState, type ReactNode } from 'react';
import { ChevronRightIcon } from 'lucide-react';
import { useTranslation } from '../../../locale/react';
import type { SourceMutation, SourceScope, SourceSettings } from '../../../../../protocol/app-server/v91';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { extensionEntries } from '../../resources/shared/inventory';
import { SettingsNotice } from '../SettingsFeedback';
import { NativeExtensions } from './NativeExtensions';
import { ExtensionDetail } from './ExtensionDetail';
import type { PageFocus } from '../machines/navigation';
import { FilterTabs, Search } from '../primitives/aria';
import { SettingsPageShell, SettingsGroup } from '../../../presentation/settings/SettingsPageShell';
import { sourceView } from '../projection';
import { PageTransactionFooter } from '../forms/bridge';
import { WorkspaceFollowGlobal } from '../WorkspaceFollowGlobal';
import { settingsContentCss } from '../../../presentation/settings/settingsContentCss';

export type ExtensionFilter = 'all' | 'managed_python' | 'native';

/** The Extensions product page. */
export function ExtensionsPage({
  source,
  scope,
  revision,
  focus,
  onFocus,
  filter,
  onFilter,
  refresh,
  refreshing,
  scopeControl,
  bodyDisabled = false,
}: {
  source: SourceSettings;
  scope: SourceScope;
  revision?: string;
  focus?: PageFocus['extensions'];
  onFocus: (focus?: PageFocus['extensions']) => void;
  filter: ExtensionFilter;
  onFilter: (filter: ExtensionFilter) => void;
  refresh?: () => void;
  refreshing?: boolean;
  scopeControl?: ReactNode;
  bodyDisabled?: boolean;
}) {
  const tx = useTranslation();
  const [query, setQuery] = useState('');
  if (focus) {
    return (
      <ExtensionDetail
        source={source}
        scope={scope}
        revision={revision}
        name={focus.name}
        onFocus={onFocus}
        bodyDisabled={bodyDisabled}
      />
    );
  }

  const plugins = scope === 'workspace' ? sourceView(source, 'workspace')?.authored?.agent?.plugins : undefined;
  const hasWorkspaceOverrides = scope === 'workspace' && (
    plugins?.todo != null || plugins?.goal != null || plugins?.scheduler != null || plugins?.agent_status != null
  );
  const workspaceRemovals: SourceMutation[] = scope === 'workspace' ? [
    ...(plugins?.todo != null ? [{ kind: 'config', mutation: { unit: 'todo', authored: null } } as const] : []),
    ...(plugins?.goal != null ? [{ kind: 'config', mutation: { unit: 'goal', authored: null } } as const] : []),
    ...(plugins?.scheduler != null ? [{ kind: 'config', mutation: { unit: 'scheduler', authored: null } } as const] : []),
    ...(plugins?.agent_status != null ? [{ kind: 'config', mutation: { unit: 'agent_status', authored: null } } as const] : []),
  ] : [];

  const entries = extensionEntries(source, scope, 'managed_python').filter(row =>
    row.name.toLocaleLowerCase().includes(query.toLocaleLowerCase()),
  );

  return (
    <SettingsPageShell
      className={`${settingsContentCss.settings} ${settingsContentCss.page}`}
      title={tx('settings:extensions-page.extensions')}
      bodyDisabled={bodyDisabled}
      footer={filter !== 'managed_python' && <PageTransactionFooter />}
      toolbar={
        <>
          {scopeControl}
          <Button variant="outline" size="sm" onClick={refresh} disabled={refreshing}>
            {tx('settings:catalog.refresh')}
          </Button>
        </>
      }
    >
      <FilterTabs
        label={tx('settings:extensions-page.extension-kinds')}
        value={filter}
        onChange={onFilter}
        options={[
          ['all', tx('settings:copy.all')],
          ['managed_python', tx('settings:copy.python')],
          ['native', tx('settings:copy.native')],
        ]}
      >
        {filter !== 'managed_python' && (
          revision !== undefined ? (
            <WorkspaceFollowGlobal scope={scope} hasOverrides={hasWorkspaceOverrides} authoredRemovals={workspaceRemovals} units={['todo', 'goal', 'scheduler', 'agent_status']}>
              <SettingsGroup title={tx('settings:native-extensions.native-extensions')}>
                <NativeExtensions source={source} scope={scope} revision={revision} />
              </SettingsGroup>
            </WorkspaceFollowGlobal>
          ) : (
            <SettingsGroup title={tx('settings:native-extensions.native-extensions')}>
              <NativeExtensions source={source} scope={scope} revision={revision} />
            </SettingsGroup>
          )
        )}
        {filter !== 'native' && (
          <SettingsGroup plain title={tx('settings:extensions.managed-python')}>
            <Search label={tx('settings:extensions-page.find-an-extension')} value={query} onChange={setQuery} placeholder={tx('settings:extensions-page.find-an-extension')} />
            {entries.length > 0 ? (
              <div className="flex flex-col divide-y divide-border/70 border-y border-border/70">
                {entries.map(entry => {
                  const tone = entry.diagnostics.length ? 'error' : entry.relationship === 'inherited' ? 'success' : undefined;
                  return (
                    <section key={entry.name} className="flex flex-col py-2.5 px-2 -mx-2 rounded-lg transition-colors hover:bg-accent/60">
                      <div className="flex items-center gap-2.5 min-w-0">
                        <strong className="truncate text-sm font-medium text-foreground flex-1 min-w-0" title={entry.name}>{entry.name}</strong>
                        <Badge
                          variant={tone === 'error' ? 'error' : tone === 'success' ? 'success' : 'outline'}
                          size="sm"
                          data-tone={tone}
                        >
                          {entry.relationship}
                        </Badge>
                        <Button
                          variant="ghost"
                          size="icon-sm"
                          aria-label={`${entry.name} →`}
                          onClick={() => onFocus({ kind: 'extension', family: 'managed_python', name: entry.name })}
                        >
                          <ChevronRightIcon className="size-4 text-muted-foreground" aria-hidden="true" />
                        </Button>
                      </div>
                      {!!entry.diagnostics.length && <SettingsNotice text={entry.diagnostics[0]} />}
                    </section>
                  );
                })}
              </div>
            ) : (
              <p className={settingsContentCss.hintCls}>{tx('settings:catalog.empty')}</p>
            )}
          </SettingsGroup>
        )}
      </FilterTabs>
    </SettingsPageShell>
  );
}
