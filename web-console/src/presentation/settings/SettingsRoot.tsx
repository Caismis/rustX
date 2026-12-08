import { useTranslation } from '../../locale/react';
/* Copyright (c) 2026 DeepSeek. MIT. See PROVENANCE.md. */
import { useCallback, useEffect, useRef, useState, type ReactNode, type RefObject } from 'react';
import { Tabs, TabsContent, TabsList, TabsTab } from '@/components/ui/tabs';
import clsx from 'clsx';
import { Menu } from '../primitives/Menu';
import { IconChevronDownOutline14 } from '../primitives/icons';
import { settingsWorkflowCss } from './settingsWorkflowCss';

/** One primary Settings page as the panel presents it. The icon is a
 * recognition aid only: the label is always the page's accessible name. */
export interface SettingsPageEntry { id: string; label: string; icon: ReactNode }

/** A first-class Settings page with internal section navigation. Container
 * queries choose the section tabs or compact menu; neither owns Shell routing.
 * Native configuration actors outlive this retained presentation. */
export function SettingsPanel({ pages, activeId, onSelect, visible = true, children }: {
  pages: readonly SettingsPageEntry[]; activeId: string; onSelect: (id: string) => void;
  visible?: boolean; children: ReactNode;
}) {
  const tx = useTranslation();
  const [sections, setSections] = useState(false);
  const panelRef = useRef<HTMLElement>(null);
  const [panelNode, setPanelNode] = useState<HTMLElement | null>(null);
  const attachPanel = useCallback((node: HTMLElement | null) => {
    panelRef.current = node;
    setPanelNode(node);
  }, []);
  const sectionTriggerRef = useRef<HTMLButtonElement>(null);
  useNavigationFocusHandoff(panelNode, sectionTriggerRef);
  useEffect(() => { if (!visible) setSections(false); }, [visible]);
  const active = pages.find(page => page.id === activeId)!;
  return (
    <section ref={attachPanel} className="flex-1 min-w-0 min-h-0 h-full flex overflow-hidden bg-background text-foreground [container:settings/inline-size]" aria-label={tx('settings:settings.settings')} tabIndex={-1} data-settings-page>
      <div className="flex-1 min-w-0 min-h-0 grid grid-cols-[216px_minmax(0,1fr)] grid-rows-[auto_minmax(0,1fr)] [grid-template-areas:'nav_header'_'nav_options'] w-full outline-none [@container_settings_(max-width:680px)]:grid-cols-[minmax(0,1fr)] [@container_settings_(max-width:680px)]:[grid-template-areas:'header'_'options']">
        <header data-settings-header="" className="[grid-area:header] hidden grid-cols-[minmax(0,1fr)] items-center gap-x-3 gap-y-2 min-h-[56px] pt-3.5 pe-4 pb-2.5 ps-7 box-border [@container_settings_(max-width:680px)]:grid [@container_settings_(max-width:680px)]:px-4 [@container_settings_(max-width:680px)]:py-3 [@container_settings_(max-width:680px)]:border-b [@container_settings_(max-width:680px)]:border-border">
          <div className="min-w-0 [@container_settings_(max-width:680px)]:block">
            <Menu open={sections} onClose={() => setSections(false)} autoFocus focusOwner={panelRef}
              items={pages.map(page => ({ id: page.id, label: page.label, icon: page.icon }))} selectedId={activeId}
              onSelect={id => { setSections(false); onSelect(id); }}
              anchor={<button ref={sectionTriggerRef} type="button" data-settings-section-trigger="" className="inline-flex items-center gap-2 max-w-full h-9 px-3 box-border border border-input rounded-lg bg-card cursor-pointer text-sm leading-5 font-medium text-foreground shadow-xs/5 hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring" aria-haspopup="menu" aria-expanded={sections}
                aria-label={tx('settings:settings-root.settings-page-value', { p0: active.label })} onClick={() => setSections(open => !open)}>
                <span className="flex-none inline-flex size-4 items-center justify-center text-muted-foreground" aria-hidden="true">{active.icon}</span>
                <span className="min-w-0 overflow-hidden whitespace-nowrap text-ellipsis">{active.label}</span>
                <IconChevronDownOutline14 className="flex-none text-muted-foreground" />
              </button>} />
          </div>
        </header>
        <Tabs className="contents" orientation="vertical" value={activeId} onValueChange={key => { onSelect(String(key)); }}>
          <nav className="border-r border-border bg-[var(--dsw-specific-sidebar-fill)] flex-none flex flex-col gap-4 [grid-area:nav] min-h-0 pt-5 px-3 pb-0 box-border [@container_settings_(max-width:680px)]:hidden" aria-label={tx('settings:navigation.rail')} data-settings-navigation="">
            <div className="px-3 text-[15px] leading-6 font-semibold tracking-tight text-foreground">{tx('settings:settings.settings')}</div>
            <TabsList activateOnFocus variant="underline" className={clsx('flex flex-col gap-1 overflow-y-auto min-h-0 pb-5 [&>[data-slot=tab-indicator]]:hidden', settingsWorkflowCss.pageTabs)} aria-label={tx('settings:settings-root.settings-pages')}>
              {pages.map(page => (
                <TabsTab key={page.id} value={page.id} className={settingsWorkflowCss.pageTab}>
                  <span className="flex-none inline-flex size-4 items-center justify-center text-current opacity-85" aria-hidden="true">{page.icon}</span>
                  <span className={settingsWorkflowCss.pageTabLabel}>{page.label}</span>
                </TabsTab>
              ))}
            </TabsList>
          </nav>
          <div className="[grid-area:options] min-w-0 min-h-0 flex overflow-hidden [&_[role=tabpanel]]:flex-1 [&_[role=tabpanel]]:min-w-0 [&_[role=tabpanel]]:min-h-0 [&_[role=tabpanel]]:flex [&_[role=tabpanel]]:flex-col [&_[role=tabpanel]]:overflow-hidden">
            <TabsContent key={activeId} value={activeId} className={settingsWorkflowCss.pageTabPanel}>{children}</TabsContent>
          </div>
        </Tabs>
      </div>
    </section>
  );
}

/** A page tab on the rail — not a tab list inside a page's content. */
const RAIL_TAB = 'nav[data-settings-navigation] [role="tab"]';

function useNavigationFocusHandoff(panel: HTMLElement | null, sectionTriggerRef: RefObject<HTMLButtonElement | null>): void {
  useEffect(() => {
    if (panel === null) return;
    const onFocusOut = (event: FocusEvent) => {
      const control = event.target;
      if (event.relatedTarget !== null || !(control instanceof HTMLElement) || !control.isConnected || control.checkVisibility()) return;
      const counterpart = control === sectionTriggerRef.current
        ? panel.querySelector<HTMLElement>(`${RAIL_TAB}[aria-selected="true"]`)
        : control.matches(RAIL_TAB) ? sectionTriggerRef.current : undefined;
      if (counterpart === undefined) return;
      for (const owner of [counterpart, panel]) {
        owner?.focus({ preventScroll: true });
        if (document.activeElement === owner) return;
      }
    };
    panel.addEventListener('focusout', onFocusOut);
    return () => { panel.removeEventListener('focusout', onFocusOut); };
  }, [panel, sectionTriggerRef]);
}
