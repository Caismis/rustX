import { useLayoutEffect, type ReactNode } from 'react';
import { ChevronRightIcon } from 'lucide-react';
import { useTranslation } from '../../../locale/react';
import type { SourceScope, SourceSettings } from '../../../../../protocol/app-server/v99';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { extensionEntries } from '../../resources/shared/inventory';
import { SettingsNotice } from '../SettingsFeedback';
import { extensions, groups, matches } from '../tools/ToolFields';
import { ExtensionDetail } from './ExtensionDetail';
import type { PageFocus } from '../machines/navigation';
import { FilterTabs, Search } from '../primitives/aria';
import { SettingsPageShell, SettingsGroup } from '../../../presentation/settings/SettingsPageShell';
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
  scopeControl, query, setQuery, origin, configure,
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
  query: string; setQuery: (query: string) => void; origin?: string; configure: (name: string) => void;
  bodyDisabled?: boolean;
}) {
  const tx = useTranslation();
  useLayoutEffect(() => {
    if (origin && !bodyDisabled) document.getElementById(`configure-${origin}`)?.focus();
  }, [origin, bodyDisabled]);
  if (focus) {
    return (
      <ExtensionDetail
        source={source}
        scope={scope}
        revision={revision}
        name={focus.name} configure={configure}
        onFocus={onFocus}
        bodyDisabled={bodyDisabled}
      />
    );
  }

  const native = extensions.filter(id => matches(query, id, tx(`settings:owner.${id}`), ...groups[id]));
  const entries = extensionEntries(source, scope, 'managed_python').filter(row =>
    row.name.toLocaleLowerCase().includes(query.toLocaleLowerCase()),
  );

  return (
    <SettingsPageShell
      className={`${settingsContentCss.settings} ${settingsContentCss.page}`}
      title={tx('settings:extensions-page.extensions')}
      bodyDisabled={bodyDisabled}
      toolbar={
        <>
          {scopeControl}
          <Button variant="outline" size="sm" onClick={refresh} disabled={refreshing}>
            {tx('settings:catalog.refresh')}
          </Button>
        </>
      }
    >
      <Search label={tx('settings:extensions-page.find-an-extension')} value={query} onChange={setQuery} placeholder={tx('settings:extensions-page.find-an-extension')} />
      {revision === undefined && <p role="status">{tx('settings:extension-detail.structured-editing-of-this-source-s-rustx-toml-is-unavailable-be')}</p>}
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
        {filter !== 'managed_python' && <SettingsGroup title={tx('settings:native-extensions.native-extensions')}>
          {native.map(id => <div key={id} className="flex flex-wrap items-center justify-between gap-2 py-2">
            <strong className="text-sm font-medium">{tx(`settings:owner.${id}`)}</strong>
            <Button id={`configure-${id}`} size="sm" variant="outline" disabled={revision === undefined}
              aria-label={tx('settings:tools-page.configure-name', { name: tx(`settings:owner.${id}`) })} onClick={() => configure(id)}>
              {tx('settings:tools-page.configure')}
            </Button>
          </div>)}
          {!native.length && <p className={settingsContentCss.hintCls}>{tx('settings:catalog.empty')}</p>}
        </SettingsGroup>}
        {filter !== 'native' && (
          <SettingsGroup plain title={tx('settings:extensions.managed-python')}>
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
