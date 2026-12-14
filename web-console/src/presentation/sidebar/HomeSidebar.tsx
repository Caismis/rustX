/* Copyright (c) 2026 DeepSeek. MIT. Adapted Home sidebar; see PROVENANCE.md. */
import { useEffect, useRef, useState, type ReactNode } from 'react';
import clsx from 'clsx';
import { useTranslation } from '../../locale/react';
import { Tooltip } from '../primitives/Tooltip';
import { SidebarIcon } from './SidebarIcon';

/** Home owns conversation browsing. Primary destinations live in a separate rail. */
export function HomeSidebar({ width, toggleSidebar, startSession, browser, footer }: {
 width: number; toggleSidebar: () => void; startSession: () => void;
 browser: ReactNode; footer?: ReactNode;
}) {
 const tx = useTranslation();
 const [pointerInside, setPointerInside] = useState(false);
 const linger = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
 const cancelLinger = () => { clearTimeout(linger.current); linger.current = undefined; };
 useEffect(() => cancelLinger, []);
 return <div aria-label={tx('sidebar:sidebar-root.sidebar')} className={clsx('[--dsh-sidebar-inline-padding:12px] [--dsh-scrollbar-thumb:var(--scroll-thumb)] [--dsh-scrollbar-thumb-hover:var(--scroll-hover)] flex flex-col h-full px-[var(--dsh-sidebar-inline-padding)] py-[6px] box-border bg-sidebar text-foreground text-[14px] [[data-platform=darwin]_&]:bg-transparent', !pointerInside && '[--dsh-scrollbar-thumb:transparent] [--dsh-scrollbar-thumb-hover:transparent]')} style={{ width }}
 onPointerEnter={() => { cancelLinger(); setPointerInside(true); }}
 onPointerLeave={() => { cancelLinger(); linger.current = setTimeout(() => setPointerInside(false), 2000); }}>
 <div className="flex-none flex items-center gap-[8px] h-[60px] pt-[8px] pr-0 pb-[8px] pl-[4px] mb-[4px] box-border [[data-platform=darwin]:not([data-fullscreen])_&]:min-h-[60px] [[data-windows-titlebar]_&]:h-[40px] [[data-windows-titlebar]_&]:m-0 [[data-windows-titlebar]_&]:p-0 [[data-windows-titlebar]_&]:pl-[4px]" data-window-drag>
 <img className="block h-full w-auto max-w-full min-w-0 mr-auto object-contain [[data-ds-dark-theme]_&]:content-[url(/rustx-logo-dark.png)]" src="/rustx-logo.png" width={414} height={240} alt="rustX" />
 <Tooltip label={tx('sidebar:toggle.collapse')} delayMs={500}>
 <button type="button" data-sidebar-toggle className="flex-none inline-flex items-center justify-center w-[28px] h-[28px] p-0 border-0 rounded-sm bg-transparent cursor-pointer text-muted-foreground hover:bg-accent focus-visible:[outline:var(--focus-width)_solid_var(--ring,var(--link))] focus-visible:outline-offset-[-2px]" aria-label={tx('sidebar:toggle.collapse')} onClick={toggleSidebar}><SidebarIcon name="panel-left-close" size={16} /></button>
 </Tooltip>
 </div>
 <button type="button" className="flex-none flex items-center justify-center gap-[6px] h-[38px] px-[12px] py-[8px] mt-0 mx-[2px] mb-[12px] [border:1px_solid_var(--input)] rounded-md bg-card text-foreground font-medium leading-[22px] cursor-pointer hover:bg-accent focus-visible:[outline:var(--focus-width)_solid_var(--ring,var(--link))] focus-visible:outline-offset-[-2px]" aria-label={tx('sidebar:session.new.label')} onClick={startSession}>
 <SidebarIcon name="square-pen" size={14}/><span>{tx('sidebar:session.new')}</span>
 </button>
 <div className="flex-1 min-h-0 flex flex-col ml-[-4px] mr-[calc(-1*var(--dsh-sidebar-inline-padding))] pl-[4px] overflow-hidden">{browser}</div>
 {footer && <div className="flex-none flex items-center gap-[8px]">{footer}</div>}
 </div>;
}
