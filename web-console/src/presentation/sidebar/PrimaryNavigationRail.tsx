import type { ReactNode } from 'react';
import clsx from 'clsx';
import { Tooltip } from '../primitives/Tooltip';

export interface PrimaryNavigationItem {
  id: string; label: string; icon: ReactNode; select: () => void;
  controls?: string; expanded?: boolean;
}

/** Permanent, presentation-only navigation. Selection comes from the committed route. */
export function PrimaryNavigationRail({ label, items, settings, activeId, feedback }: {
  label: string; items: readonly PrimaryNavigationItem[]; settings: PrimaryNavigationItem;
  activeId: string; feedback?: ReactNode;
}) {
  const control = (item: PrimaryNavigationItem) => <Tooltip key={item.id} label={item.label} delayMs={300}>
    <button type="button" className={clsx('flex-none flex items-center justify-center w-[40px] h-[40px] p-0 border-0 rounded-md bg-transparent text-muted-foreground cursor-pointer [-webkit-app-region:no-drag] [&>span]:flex [&>span]:items-center [&>span]:justify-center hover:bg-accent hover:text-foreground focus-visible:[outline:var(--focus-width)_solid_var(--ring,var(--link))] focus-visible:outline-offset-[-2px]', activeId === item.id && 'bg-secondary! text-foreground!')} data-destination={item.id}
      aria-label={item.label} aria-current={activeId === item.id ? 'page' : undefined}
      aria-controls={item.controls} aria-expanded={item.expanded} onClick={item.select}>
      <span aria-hidden="true">{item.icon}</span>
    </button>
  </Tooltip>;
  return <nav aria-label={label} className="flex flex-col h-full box-border pt-[18px] px-[8px] pb-[12px] bg-sidebar text-foreground [[data-platform=darwin]:not([data-fullscreen])_&]:pt-[58px]" data-primary-navigation>
    <div className="flex flex-col items-center gap-[10px]">{items.map(control)}</div>
    <div className="flex flex-col items-center gap-[10px] mt-auto pt-[12px]">{feedback}{control(settings)}</div>
  </nav>;
}
