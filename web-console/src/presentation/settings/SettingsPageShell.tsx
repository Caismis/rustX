import { useTranslation } from '../../locale/react';
import { useEffect, useRef } from 'react';
import type { ReactNode, Ref } from 'react';
import clsx from 'clsx';
import { Button } from '@/components/ui/button';
import {
  Breadcrumb,
  BreadcrumbItem,
  BreadcrumbList,
  BreadcrumbPage,
  BreadcrumbSeparator,
} from '@/components/ui/breadcrumb';
import { IconChevronLeftOutline14 } from '../primitives/icons';
import { settingsPageShellCss } from './settingsPageShellCss';

/** coss Breadcrumb navigation bar for sub-views and resource detail editors. */
export function SettingsBackButton({
  label,
  current,
  onClick,
  className,
  disabled,
}: {
  label: ReactNode;
  current?: ReactNode;
  onClick: () => void;
  disabled?: boolean;
  className?: string;
}) {
  // The breadcrumb renders a <nav> landmark, which must carry an accessible
  // name so it does not collide unlabelled with the "Settings pages" rail.
  const tx = useTranslation();
  return (
    <Breadcrumb aria-label={tx('settings:aria.back-navigation')} className={clsx(settingsPageShellCss.breadcrumbBar, className)}>
      <BreadcrumbList role="presentation">
        <BreadcrumbItem role="presentation">
          <button type="button" className={settingsPageShellCss.backButton} disabled={disabled} onClick={onClick}>
            <span className={settingsPageShellCss.backIcon} aria-hidden="true">
              <IconChevronLeftOutline14 />
            </span>
            <span>{label}</span>
          </button>
        </BreadcrumbItem>
        {current != null && (
          <>
            <BreadcrumbSeparator />
            <BreadcrumbItem role="presentation">
              <BreadcrumbPage className={settingsPageShellCss.crumbCurrent}>{current}</BreadcrumbPage>
            </BreadcrumbItem>
          </>
        )}
      </BreadcrumbList>
    </Breadcrumb>
  );
}

/** Shared coss page skeleton every Settings and resource detail page uses:
 * fixed head (breadcrumb, title, description, toolbar), scrolling canvas, and
 * optional pinned transaction footer. */
export function SettingsPageShell({
  title,
  description,
  breadcrumb,
  toolbar,
  footer,
  bodyDisabled = false,
  children,
  className,
}: {
  title?: ReactNode;
  description?: ReactNode;
  breadcrumb?: ReactNode;
  toolbar?: ReactNode;
  footer?: ReactNode;
  bodyDisabled?: boolean;
  children: ReactNode;
  className?: string;
}) {
  return (
    <section className={clsx(settingsPageShellCss.shell, className)}>
      {(title || toolbar || breadcrumb) && (
        <header className={settingsPageShellCss.pageHead}>
          <div className={settingsPageShellCss.headInner}>
            <div className={settingsPageShellCss.headTitle}>
              {breadcrumb}
              {title && <h1 className={settingsPageShellCss.titleCls}>{title}</h1>}
              {description && <p className={settingsPageShellCss.descriptionCls}>{description}</p>}
            </div>
            {toolbar && <div className={settingsPageShellCss.headToolbar}>{toolbar}</div>}
          </div>
        </header>
      )}
      <div className={settingsPageShellCss.pageBody}>
        <fieldset disabled={bodyDisabled} className={settingsPageShellCss.bodyFieldset}>
          <div className={settingsPageShellCss.canvas}>{children}</div>
        </fieldset>
      </div>
      {footer != null && footer}
    </section>
  );
}

/** Pinned footer for transactional settings/resource editors: status left,
 * ghost Cancel and DeepSeek-Blue Save right. */
export function SettingsPageFooter({
  dirty,
  cancelEnabled = false,
  saving,
  status,
  onCancel,
  onSave,
  leading,
}: {
  dirty: boolean;
  cancelEnabled?: boolean;
  saving?: boolean;
  status?: ReactNode;
  leading?: ReactNode;
  onCancel: () => void;
  onSave: () => void;
}) {
  const tx = useTranslation();
  const buttons = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = buttons.current;
    if (saving && el && el.contains(document.activeElement)) el.focus();
  }, [saving]);
  return (
    <footer data-settings-footer="" className={settingsPageShellCss.pageFooter}>
      <div className={settingsPageShellCss.footerInner}>
        <div className={settingsPageShellCss.footerStatus}>
          {leading}
          {status}
        </div>
        <div className={settingsPageShellCss.footerButtons} ref={buttons} tabIndex={-1}>
          <Button
            variant="ghost"
            size="sm"
            disabled={(!dirty && !cancelEnabled) || !!saving}
            onClick={onCancel}
          >
            {tx('settings:aria.cancel')}
          </Button>
          <Button
            variant="default"
            size="sm"
            disabled={!dirty || !!saving}
            aria-busy={!!saving}
            onClick={onSave}
          >
            {tx(saving ? 'settings:catalog.saving' : 'settings:bridge.save')}
          </Button>
        </div>
      </div>
    </footer>
  );
}

/** A titled group of settings rows separated by clean hairline dividers. */
export function SettingsGroup({
  ref,
  title,
  description,
  action,
  plain = false,
  children,
}: {
  ref?: Ref<HTMLElement>;
  title?: ReactNode;
  description?: ReactNode;
  action?: ReactNode;
  plain?: boolean;
  children: ReactNode;
}) {
  return (
    <section ref={ref} className={settingsPageShellCss.group}>
      {(title || description || action) && (
        <div className={settingsPageShellCss.groupHead}>
          <div className={settingsPageShellCss.groupCopy}>
            {title && <h2 className={settingsPageShellCss.groupTitle}>{title}</h2>}
            {description && <p className={settingsPageShellCss.groupDescription}>{description}</p>}
          </div>
          {action}
        </div>
      )}
      <div className={plain ? settingsPageShellCss.groupPlain : settingsPageShellCss.groupCard}>{children}</div>
    </section>
  );
}

/** One settings row separated by a hairline border. Horizontal by default;
 * `vertical` stacks full-width controls below the label/description head. */
export function SettingsRow({
  label,
  description,
  badge,
  resetAction,
  control,
  vertical = false,
  children,
}: {
  label?: ReactNode;
  description?: ReactNode;
  badge?: ReactNode;
  resetAction?: ReactNode;
  control?: ReactNode;
  vertical?: boolean;
  children?: ReactNode;
}) {
  return (
    <div className={clsx(settingsPageShellCss.row, vertical && settingsPageShellCss.rowVertical)}>
      <div className={settingsPageShellCss.rowHead}>
        <div className={settingsPageShellCss.rowText}>
          {label && (
            <div className={settingsPageShellCss.rowLabel}>
              {label}
              {badge}
              {resetAction}
            </div>
          )}
          {description && <div className={settingsPageShellCss.rowDescription}>{description}</div>}
        </div>
        {control && <div className={settingsPageShellCss.rowControl}>{control}</div>}
      </div>
      {children && (vertical ? <div className={settingsPageShellCss.rowBody}>{children}</div> : children)}
    </div>
  );
}
