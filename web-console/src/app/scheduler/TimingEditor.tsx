/* Copyright (c) 2026 DeepSeek. MIT. Harness Run time controls adapted to native timing; see PROVENANCE.md. */
import { useId } from 'react';
import type { ScheduleValue, SessionTarget } from '../../../../protocol/app-server/v91';
import type { SessionSummary } from '../../client/contracts';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Select, SelectItem, SelectPopup, SelectTrigger, SelectValue } from '@/components/ui/select';
import { SegmentedControl, SegmentedControlItem } from '@/components/ui/segmented-control';
import { Textarea } from '@/components/ui/textarea';
import { useTaskCopy, type TaskTranslate } from './copy';
import type { TaskDraft } from './editor';
import { targetSession } from './model';
import { explicitRule } from './timing';

export const targetLabel = (value: ScheduleValue, t: TaskTranslate) => t(value.target.kind === 'session' ? 'destination.this_session' : value.target.kind === 'new_once' ? 'destination.new_once' : 'destination.new');

export function SessionPicker({ sessions, selected, change, disabled }: {
  sessions: ReadonlyMap<string, SessionSummary>; selected?: string; change: (id: string) => void; disabled: boolean;
}) {
  const t = useTaskCopy(), id = useId();
  const options = [...sessions.values()].map(row => ({ value: row.id, label: (row.name || row.generated_title?.text || row.preview || row.id) + ' · ' + row.cwd }));
  return <div className="flex flex-col gap-1 min-w-0 text-sm">
    <label htmlFor={id}>{t('context.session')}</label>
    <Select items={options} value={selected ?? null} disabled={disabled || !options.length} onValueChange={value => { if (value) change(value); }}>
      <SelectTrigger id={id}><SelectValue placeholder={t('context.choose')}/></SelectTrigger>
      <SelectPopup>{options.map(item => <SelectItem key={item.value} value={item.value}>{item.label}</SelectItem>)}</SelectPopup>
    </Select>
    <small className="text-muted-foreground wrap-anywhere">{selected ? t('context.hint', { id: selected }) : t('context.required')}</small>
  </div>;
}

export function TaskFields({ draft, change, disabled, record, unsafe }: {
  draft: TaskDraft; change: (patch: Partial<TaskDraft>) => void; disabled: boolean; record?: ScheduleValue; unsafe?: boolean;
}) {
  const t = useTaskCopy(), id = useId(), workflow = draft.kind === 'workflow';
  const choices: { value: SessionTarget | 'keep'; label: string }[] = [
    { value: 'this_session', label: t('destination.this_session') },
    { value: 'new_once', label: t('destination.new_once') },
    { value: 'new', label: t('destination.new') },
  ];
  if (record) choices.unshift({ value: 'keep', label: t('destination.keep', { target: targetLabel(record, t) }) });
  return <div className="flex flex-col gap-3 min-w-0 text-sm">
    <div className="flex flex-col gap-1">
      <label htmlFor={id + '-target'}>{t('destination.label')}</label>
      <Select<SessionTarget | 'keep'> items={choices} value={draft.target ?? 'keep'} disabled={disabled} onValueChange={value => { if (value) change({ target: value === 'keep' ? undefined : value }); }}>
        <SelectTrigger id={id + '-target'}><SelectValue/></SelectTrigger>
        <SelectPopup>{choices.map(item => <SelectItem key={item.value} value={item.value}>{item.label}</SelectItem>)}</SelectPopup>
      </Select>
      <small className="text-muted-foreground wrap-anywhere">{!draft.target && record ? targetSession(record) : t(draft.target === 'new_once' ? 'destination.reserve' : draft.target === 'new' ? 'destination.each' : 'destination.fixed')}</small>
    </div>
    <div className="flex flex-col gap-1">
      <label htmlFor={id + '-rule'}>{t('rule.label')}</label>
      <Textarea id={id + '-rule'} rows={3} className="font-mono text-xs" spellCheck={false} disabled={disabled} value={draft.rrule} aria-invalid={!explicitRule(draft.rrule)} aria-describedby={id + '-hint'} onChange={event => change({ rrule: event.target.value })}/>
      <small id={id + '-hint'} className="text-muted-foreground">{t('rule.hint')}</small>
    </div>
    <SegmentedControl size="sm" role="group" aria-label={t('payload.label')}>
      {(['prompt', 'workflow'] as const).map(kind => <SegmentedControlItem key={kind} type="button" disabled={disabled} aria-pressed={draft.kind === kind}
        onClick={() => { if (kind !== draft.kind) change({ kind, content: kind === 'workflow' ? '{}' : '', workflowId: '', repin: false }); }}>
        {t(kind === 'prompt' ? 'payload.prompt' : 'target.workflow')}
      </SegmentedControlItem>)}
    </SegmentedControl>
    {workflow && <div className="flex flex-col gap-1">
      <label htmlFor={id + '-workflow'}>{t('workflow.id')}</label>
      <Input type="text" id={id + '-workflow'} value={draft.workflowId} disabled={disabled || unsafe} onChange={event => change({ workflowId: event.target.value })}/>
      {record?.workflow_id && <><small className="text-muted-foreground wrap-anywhere">{t('workflow.pin', { version: record.pinned_workflow_version ?? record.workflow_id })}</small>
        {draft.workflowId === record.workflow_id && <Button type="button" variant="outline" size="coss-sm" className="self-start" aria-pressed={!!draft.repin} disabled={disabled || unsafe} onClick={() => change({ repin: !draft.repin })}>{t(draft.repin ? 'workflow.keep' : 'workflow.repin')}</Button>}
      </>}
    </div>}
    <div className="flex flex-col gap-1">
      <label htmlFor={id + '-content'}>{t(workflow ? 'content.arguments' : 'content.label')}</label>
      <Textarea id={id + '-content'} rows={5} value={unsafe && workflow ? '' : draft.content} disabled={disabled || workflow && unsafe} spellCheck={!workflow} onChange={event => change({ content: event.target.value })}/>
      {workflow && unsafe && <small role="status">{t('content.unsafe-saved')}</small>}
    </div>
  </div>;
}
