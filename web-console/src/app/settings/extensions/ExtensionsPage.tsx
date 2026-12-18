import { useLayoutEffect, type ReactNode } from 'react';
import { useTranslation } from '../../../locale/react';
import { Button } from '@/components/ui/button';
import { extensions, groups, matches } from '../tools/ToolFields';
import { Search } from '../primitives/aria';
import { SettingsPageShell, SettingsGroup } from '../../../presentation/settings/SettingsPageShell';
import { settingsContentCss } from '../../../presentation/settings/settingsContentCss';

/** The Extensions product page. */
export function ExtensionsPage({
  revision,
  refresh,
  refreshing,
  scopeControl, query, setQuery, origin, configure,
  bodyDisabled = false,
}: {
  revision?: string;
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

  const native = extensions.filter(id => matches(query, id, tx(`settings:owner.${id}`), ...groups[id]));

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
        <SettingsGroup title={tx('settings:native-extensions.native-extensions')}>
          {native.map(id => <div key={id} className="flex flex-wrap items-center justify-between gap-2 py-2">
            <strong className="text-sm font-medium">{tx(`settings:owner.${id}`)}</strong>
            <Button id={`configure-${id}`} size="sm" variant="outline" disabled={revision === undefined}
              aria-label={tx('settings:tools-page.configure-name', { name: tx(`settings:owner.${id}`) })} onClick={() => configure(id)}>
              {tx('settings:tools-page.configure')}
            </Button>
          </div>)}
          {!native.length && <p className={settingsContentCss.hintCls}>{tx('settings:catalog.empty')}</p>}
        </SettingsGroup>
    </SettingsPageShell>
  );
}
