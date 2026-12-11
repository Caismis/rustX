import { useState, type Ref } from 'react';
import clsx from 'clsx';
import { ChevronDownIcon, FolderIcon } from 'lucide-react';
import { useTranslation } from '../../../locale/react';
import { catalogCss } from '../../../presentation/catalog/catalogCss';
import { Menu } from '../../../presentation/primitives/Menu';
import { IconFolderClose16 } from '../../../presentation/primitives/icons';
import type { ProductHostWorkspace } from '../../../../shared/workspaces/host';

export function ResourceScopeControls({ tab, setTab, workspaces, workspace, pick, controlsRef }: {
  tab: 'workspace' | 'global'; setTab: (tab: 'workspace' | 'global') => void;
  workspaces: readonly ProductHostWorkspace[]; workspace?: ProductHostWorkspace; pick: (id: string) => void;
  controlsRef?: Ref<HTMLDivElement>;
}) {
  const tx = useTranslation();
  const [open, setOpen] = useState(false);
  return <div ref={controlsRef} className={catalogCss.controlsLeft}>
    <div className={catalogCss.tabs} role="tablist" aria-label={tx('resources:scope.label')}>
      {(['workspace', 'global'] as const).map(value => <button key={value} type="button" role="tab"
        aria-selected={tab === value} tabIndex={tab === value ? 0 : -1}
        className={clsx(catalogCss.tab, 'grid place-items-center', tab === value && catalogCss.tabActive)}
        onClick={() => setTab(value)} onKeyDown={event => {
          if (!['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) return;
          event.preventDefault();
          const next = event.key === 'Home' ? 'workspace' : event.key === 'End' ? 'global' : value === 'workspace' ? 'global' : 'workspace';
          setTab(next);
          const tabs = event.currentTarget.parentElement?.querySelectorAll<HTMLButtonElement>('[role="tab"]');
          tabs?.[next === 'workspace' ? 0 : 1]?.focus();
        }}>{tx(`resources:scope.${value}`)}</button>)}
    </div>
    {tab === 'workspace' && <Menu open={open} autoFocus onClose={() => setOpen(false)} selectedId={workspace?.id}
      items={workspaces.map(row => ({ id: row.id, label: row.displayName, icon: <IconFolderClose16 /> }))}
      onSelect={id => { pick(id); setOpen(false); }}
      anchor={<button type="button" className={catalogCss.chooser} aria-label={tx('resources:scope.choose')}
        aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen(value => !value)}>
        <span className={catalogCss.chooserValue}>
          <FolderIcon className="size-3.5 text-muted-foreground shrink-0" aria-hidden="true" />
          <span className="max-w-[170px] max-[600px]:max-w-[110px] truncate">{workspace?.displayName ?? tx('resources:scope.choose')}</span>
        </span>
        <ChevronDownIcon className="size-3.5 text-muted-foreground shrink-0" aria-hidden="true" />
      </button>} />}
  </div>;
}
