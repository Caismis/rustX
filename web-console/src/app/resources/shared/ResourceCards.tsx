import type { ReactNode } from 'react';
import clsx from 'clsx';
import { catalogCss } from '../../../presentation/catalog/catalogCss';
import type { CatalogView } from '../../../presentation/catalog/CatalogControls';
import { resourceCatalogCss } from './resourceCatalogCss';

export function ResourceGroup({ label, count, view, empty, children }: {
  label: string; count: number; view: CatalogView; empty: ReactNode; children: ReactNode;
}) {
  return <section className={resourceCatalogCss.group} role="group" aria-label={label}>
    <h2 className={clsx(catalogCss.context, resourceCatalogCss.groupTitle)}>{label}<span aria-hidden> · </span>{count}</h2>
    {count ? <ul role="list" className={view === 'list' ? resourceCatalogCss.list : catalogCss.cards}>{children}</ul> : <div className={catalogCss.state}>{empty}</div>}
  </section>;
}

export function ResourceCard({ name, subtitle, label, icon, description, diagnostic, onOpen, availability, details, actions, menu }: {
  name: string; subtitle?: string; label?: string; icon: ReactNode; description: string; diagnostic?: string;
  onOpen?: () => void; availability?: ReactNode; details?: ReactNode; actions?: ReactNode; menu?: ReactNode;
}) {
  const heading = <>
    <span className={catalogCss.fileTile}>{icon}</span>
    <span className={catalogCss.cardName}>
      <span className={catalogCss.cardTitle}>{name}</span>
      {subtitle && <span className={catalogCss.cardId}>{subtitle}</span>}
    </span>
  </>;
  return <li aria-label={name} className={clsx(catalogCss.card, resourceCatalogCss.resourceCard, diagnostic && catalogCss.invalidCard)}>
    <div className={resourceCatalogCss.cardHeading}>
      {onOpen ? <button type="button" className={catalogCss.cardOpen} aria-label={label ?? name} onClick={onOpen}>
        {heading}
      </button> : <div className={catalogCss.cardStatic}>{heading}</div>}
      {(availability || menu) && <div className={resourceCatalogCss.headControls}>
        {availability && <div className={catalogCss.enable}>{availability}</div>}
        {menu}
      </div>}
    </div>
    {(diagnostic || description) && <p className={clsx(resourceCatalogCss.descriptionCls, diagnostic && catalogCss.invalid)}>{diagnostic ?? description}</p>}
    {details && <div className="min-w-0 [.rc-list_&]:col-span-full">{details}</div>}
    {actions && <div className={resourceCatalogCss.cardActions}>{actions}</div>}
  </li>;
}
