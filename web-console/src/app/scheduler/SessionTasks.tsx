/* Copyright (c) 2026 DeepSeek. MIT. Adapted from ui-schedule/ScheduleCatalogAction; see PROVENANCE.md. */
import { createContext, useContext, useEffect, useRef, useState, type ReactNode } from 'react';
import clsx from 'clsx';
import type { AppServerClient } from '../../client/app-server';
import type { ScheduleValue } from '../../../../protocol/app-server/v102';
import { useLocale } from '../../locale/react';
import { Button } from '@/components/ui/button';
import { Toast } from '../../presentation/primitives/Toast';
import { Tooltip } from '../../presentation/primitives/Tooltip';
import { IconClockOutline16, IconTrashOutline16 } from '../../presentation/primitives/icons';
import { PickerPopover } from './PickerPopover';
import { useTaskCatalog, forSession, taskRef, taskKey, type TaskRef } from './model';
import { useTaskCopy } from './copy';
import { displayInstant } from './timing';
import { TaskDeleteDialog } from './TaskDetail';

export interface TaskNavigation { openTask: (task: TaskRef, title: string) => void; openTasks: () => void }
const Navigation = createContext<TaskNavigation | undefined>(undefined);
export function TaskNavigationProvider({ value, children }: { value: TaskNavigation; children: ReactNode }) {
 return <Navigation.Provider value={value}>{children}</Navigation.Provider>;
}
export const useTaskNavigation = () => useContext(Navigation);

export function SessionTasks({ client, sessionId, nodeId, disabled }: { client: AppServerClient; sessionId: string; nodeId: string; disabled?: boolean }) {
 const t = useTaskCopy(), locale = useLocale().active, navigation = useTaskNavigation();
 const { model, records, connected, issue, loading } = useTaskCatalog(client, true);
 const [open, setOpen] = useState(false), [deleting, setDeleting] = useState<ScheduleValue>();
 useEffect(() => { setOpen(false); }, [sessionId, nodeId]);
 const anchor = useRef<HTMLButtonElement>(null);
 const rows = records.filter(row => forSession(row, sessionId))
 .sort((a, b) => (a.scheduledAt ?? '').localeCompare(b.scheduledAt ?? ''));
 const known = useRef(false); if (rows.length) known.current = true;
 if (!rows.length && !(issue && known.current)) return null;
 const label = rows.length === 1 ? t('header.count-one') : rows.length ? t('header.count', { count: rows.length }) : t('header.reminders');
 const show = (row: ScheduleValue) => { setOpen(false); navigation?.openTask(taskRef(row), row.title); };
 return <span className="relative ml-[4px]">
 <Tooltip label={label}><button ref={anchor} type="button" className="inline-flex flex-none items-center justify-center w-[28px] h-[28px] p-0 border-0 rounded-xl bg-transparent text-muted-foreground cursor-pointer [&_svg]:flex-none focus-visible:text-muted-foreground focus-visible:bg-accent hover:text-muted-foreground hover:bg-accent aria-expanded:bg-accent" disabled={disabled} aria-label={label}
 aria-haspopup={rows.length === 1 ? undefined : 'dialog'} aria-expanded={rows.length === 1 ? undefined : open}
 onClick={() => { if (rows.length === 1 && navigation) show(rows[0]); else setOpen(!open); }}><IconClockOutline16/></button></Tooltip>
 <PickerPopover open={open} anchorRef={anchor} label={t('header.reminders')} className="fixed z-[100] box-border flex flex-col gap-[1px] w-[336px] max-w-[min(336px,calc(100vw-32px))] max-h-[min(420px,calc(100vh-140px))] m-0 p-[3px] overflow-auto list-none border-0 rounded-lg bg-popover [--dsh-scrollbar-thumb:var(--scroll-thumb)] [--dsh-scrollbar-thumb-hover:var(--scroll-hover)] shadow-[var(--shadow-md)]" onClose={() => setOpen(false)}>
 {issue && <div className="flex items-start shrink-0 gap-[2px] box-border w-full min-h-[48px] px-[12px] py-[10px] rounded-md text-foreground"><p>{t('list.error')}</p><Button variant="ghost" size="sm" disabled={loading || !connected} onClick={() => void model.refresh()}>{t('action.retry')}</Button></div>}
 <ul className="list-none m-0 p-0">{rows.map(row => {
 const next = row.scheduledAt && displayInstant(row.scheduledAt, locale), overdue = row.scheduledAt && Date.parse(row.scheduledAt) < Date.now();
 return <li key={taskKey(taskRef(row))} className={clsx('flex items-start shrink-0 gap-[2px] box-border w-full min-h-[48px] px-[12px] py-[10px] rounded-md text-foreground', 'relative hover:bg-accent', overdue && 'bg-[var(--warning-subtle)]! hover:bg-[var(--warning-subtle)]!')}>
 <div className="flex flex-1 flex-col gap-[3px] min-w-0"><button type="button" className={clsx('text-[13px] leading-[18px] wrap-anywhere whitespace-normal', 'block p-0 border-0 bg-none [color:inherit] text-left cursor-pointer after:content-[""] after:absolute after:inset-0 after:rounded-md focus-visible:outline-none focus-visible:after:[outline:2px_solid_var(--ring,var(--link))] focus-visible:after:-outline-offset-2')} onClick={() => show(row)}>{row.title}</button>
 <span className={clsx('flex flex-wrap items-center gap-[4px] min-w-0 text-muted-foreground text-[10px] leading-[15px]', overdue && 'text-warning-foreground!')}>{row.rrule}</span>
 {next && <span className="flex flex-wrap items-center gap-[4px] min-w-0 text-muted-foreground text-[10px] leading-[15px]">{next.absolute} <span className="min-w-0 wrap-anywhere">({next.relative})</span></span>}
 </div>
 <button type="button" className="relative inline-flex flex-none items-center justify-center w-[20px] h-[20px] p-0 border-0 rounded-sm bg-none text-muted-foreground cursor-pointer disabled:cursor-wait focus-visible:text-foreground focus-visible:bg-accent hover:text-foreground hover:bg-accent" aria-label={t('action.delete') + ' · ' + row.title} disabled={!connected} onClick={() => setDeleting(row)}><IconTrashOutline16 size={14}/></button>
 </li>;
 })}</ul>
 <Button variant="ghost" size="sm" className="w-full" onClick={() => { setOpen(false); navigation?.openTasks(); }}>{t('header.more')}</Button>
 </PickerPopover>
 {deleting && <TaskDeleteDialog client={client} record={deleting} scope={{ session_id: sessionId, node_id: nodeId }} close={() => setDeleting(undefined)}/>}
 </span>;
}
export function SchedulerNotices({ client }: { client: AppServerClient }) {
 const { model, notice, noticeId } = useTaskCatalog(client), t = useTaskCopy();
 return notice && <Toast key={noticeId} tone={notice === 'failed' ? undefined : 'success'}
 text={t(notice === 'deleted' ? 'delete.success' : notice === 'updated' ? 'edit.saved' : 'edit.error')} onDone={model.dismissNotice}/>;
}
