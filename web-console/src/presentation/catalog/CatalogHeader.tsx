import type { ReactNode, Ref } from 'react';
import { catalogCss } from './catalogCss';

/** One catalog title with its action group. Captions that restate the title are omitted by design. */
export function CatalogHeader({ id, title, titleRef, children }: { id?: string; title: string; titleRef?: Ref<HTMLHeadingElement>; children?: ReactNode }) {
  return <header className={catalogCss.pageHead}>
    <h1 id={id} ref={titleRef} tabIndex={-1} className={catalogCss.pageTitle}>{title}</h1>
    {children && <div className={catalogCss.pageActions}>{children}</div>}
  </header>;
}
