import type { ReactNode, Ref } from 'react';
import { PlusIcon, RefreshCwIcon } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { useTranslation } from '../../locale/react';
import { CatalogSearch } from './CatalogControls';
import { catalogCss } from './catalogCss';

export function CatalogAction({ label, action = 'new', disabled, onClick }: {
  label: string; action?: 'new' | 'import'; disabled: boolean; onClick: () => void;
}) {
  const tx = useTranslation();
  return <Button type="button" variant="default" aria-label={label} disabled={disabled} onClick={onClick}>
    <PlusIcon className="size-3.5" aria-hidden="true" />
    <span>{tx(action === 'import' ? 'resources:catalog.import' : 'resources:catalog.new')}</span>
  </Button>;
}

export function CatalogHeader({ id, title, titleRef, query, onQuery, searchLabel, onRefresh, refreshDisabled, refreshLabel, children }: {
  id?: string; title: string; titleRef?: Ref<HTMLHeadingElement>; children?: ReactNode;
  query: string; onQuery: (value: string) => void; searchLabel?: string;
  onRefresh: () => void; refreshDisabled: boolean; refreshLabel?: string;
}) {
  const tx = useTranslation();
  const refresh = refreshLabel ?? tx('resources:refresh');
  return <header className={catalogCss.pageHead}>
    <h1 id={id} ref={titleRef} tabIndex={-1} className={catalogCss.pageTitle}>{title}</h1>
    <div className={catalogCss.pageActions}>
      <CatalogSearch label={searchLabel ?? tx('resources:search', { p0: title })} value={query} onChange={onQuery} />
      <Button type="button" variant="ghost" size="icon" aria-label={refresh} title={refresh}
        disabled={refreshDisabled} onClick={onRefresh}>
        <RefreshCwIcon className="size-4" aria-hidden="true" />
      </Button>
      {children}
    </div>
  </header>;
}
