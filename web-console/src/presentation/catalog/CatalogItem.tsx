import { createContext, useContext, useId, useState, type ReactNode } from 'react';
import { ChevronDownIcon } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { catalogCss } from './catalogCss';
import type { CatalogView } from './CatalogControls';

export function CatalogGroup({ label, count, view, empty, children }: {
  label: string; count: number; view: CatalogView; empty: ReactNode; children: ReactNode;
}) {
  return <section className="mt-8 first:mt-0" role="group" aria-label={label}>
    <h2 className={catalogCss.context}>{label} <span className={catalogCss.muted}>{count}</span></h2>
    {count ? <ul role="list" className={view === 'list' ? catalogCss.list : catalogCss.cards}>{children}</ul>
      : <div className={catalogCss.state}>{empty}</div>}
  </section>;
}

const PanelContext = createContext<{ id: string; expanded: boolean } | null>(null);

/** Only the editable fields collapse. Pending outcomes and recovery stay beside the row. */
export function CatalogPanel({ children }: { children: ReactNode }) {
  const panel = useContext(PanelContext);
  if (!panel) return children;
  return <div id={panel.id} hidden={!panel.expanded} className="mt-3 min-w-0 rounded-lg bg-muted p-3 wrap-anywhere">
    {children}
  </div>;
}

export function CatalogItem({ name, subtitle, label, icon, description, diagnostic, onOpen, disabled, controls, disclosure, children }: {
  name: string; subtitle?: string; label?: string; icon: ReactNode; description: string; diagnostic?: string;
  onOpen?: () => void; disabled?: boolean; controls?: ReactNode; children?: ReactNode;
  disclosure?: { label: string; content: ReactNode };
}) {
  const [expanded, setExpanded] = useState(false);
  const id = useId();
  const heading = <>
    <span className={catalogCss.fileTile}>{icon}</span>
    <span className="relative z-1 flex min-w-0 flex-1 flex-col gap-1">
      <span className="flex items-baseline gap-2">
        <span className="truncate text-sm leading-5 font-semibold" title={name}>{name}</span>
        {subtitle && <span className="max-w-2/5 shrink-0 truncate font-mono text-xs text-muted-foreground" title={subtitle}>{subtitle}</span>}
      </span>
      {diagnostic ? <span className="text-[13px] leading-5 text-warning-foreground wrap-anywhere">{diagnostic}</span>
        : description && <span className="truncate text-[13px] leading-5 text-muted-foreground" title={description}>{description}</span>}
    </span>
  </>;
  const toggle = () => setExpanded(value => !value);
  const disclosureProps = disclosure && { 'aria-expanded': expanded, 'aria-controls': id };
  return <li aria-label={name} className={catalogCss.item}>
    <div className="flex min-w-0 items-center gap-2">
      {onOpen || disclosure ? <button type="button" className={catalogCss.open} aria-label={label ?? name} onClick={onOpen ?? toggle}
        disabled={disabled} {...(!onOpen && disclosureProps)}>
        {heading}
        {!onOpen && <ChevronDownIcon aria-hidden="true" className={expanded ? 'size-4 rotate-180' : 'size-4'} />}
      </button> : <div className={catalogCss.identity}>{heading}</div>}
      {(controls || (onOpen && disclosure)) && <div className="relative flex max-w-1/2 flex-wrap items-center justify-end gap-1">
        {controls}
        {onOpen && disclosure && <Button type="button" size="icon-sm" variant="ghost" aria-label={disclosure.label}
          title={disclosure.label} {...disclosureProps} onClick={toggle}>
          <ChevronDownIcon aria-hidden="true" className={expanded ? 'size-4 rotate-180' : 'size-4'} />
        </Button>}
      </div>}
    </div>
    {children}
    {disclosure && <PanelContext value={{ id, expanded }}>
      <div className="relative">{disclosure.content}</div>
    </PanelContext>}
  </li>;
}
