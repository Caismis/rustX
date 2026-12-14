/* Copyright (c) 2026 DeepSeek. MIT. Harness rule layout adapted to native task mutations; see PROVENANCE.md. */
import { useCallback, useEffect, useState, useSyncExternalStore } from 'react';
import type { ScheduleValue } from '../../../../protocol/app-server/v91';
import { useLocale } from '../../locale/react';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { TaskChangeError, type SchedulerModel, type TaskScope } from './model';
import { useTaskCopy } from './copy';
import { prepare } from './editor';
import { displayInstant } from './timing';
import { TaskFields } from './TimingEditor';
import { taskManagerCss } from './taskManagerCss';
import { schedCss } from './schedCss';

interface RuleProps {
  record: ScheduleValue; model: SchedulerModel; connected: boolean; scope?: TaskScope;
}

export function TaskRule(props: RuleProps) {
  const { record, model } = props;
  if (!record.prompt_ref) return <RuleEditor {...props}/>;
  const key = JSON.stringify([model.client.getSnapshot().generation, record.id, record.revision, record.prompt_ref.blake3]);
  return <FrozenRule key={key} {...props}/>;
}

function FrozenRule(props: RuleProps) {
  const { model, record } = props, t = useTaskCopy();
  const [prompt, setPrompt] = useState<string | null>();
  useEffect(() => {
    if (prompt !== undefined) return;
    let active = true;
    void model.prompt(record, () => active).then(text => {
      if (active) setPrompt(text);
    }, () => { if (active) setPrompt(null); });
    return () => { active = false; };
  }, [model, record, prompt]);
  if (prompt === undefined) return <p role="status">{t('list.loading')}</p>;
  if (prompt === null) return <div role="alert" className={taskManagerCss.notice}>
    {t('list.error')}
    <Button variant="outline" size="sm" onClick={() => { void model.refresh(); setPrompt(undefined); }}>{t('action.retry')}</Button>
  </div>;
  return <RuleEditor {...props} record={{ ...record, prompt }}/>;
}

function RuleEditor({ record, model, connected, scope }: RuleProps) {
  const t = useTaskCopy(), locale = useLocale().active;
  const editor = model.editor(record);
  const subscribe = useCallback((notify: () => void) => {
    editor.observe(record);
    return editor.subscribe(notify);
  }, [editor, record]);
  const { baseline, draft, incoming, saving, error, detail } = useSyncExternalStore(subscribe, editor.getSnapshot, editor.getSnapshot);
  const disabled = !connected || saving || !scope;
  const prepared = prepare(draft, baseline.values, baseline.unsafeArguments);
  const validation = 'error' in prepared ? t(prepared.error) : undefined;
  const save = async () => {
    if (disabled || validation || incoming || editor.getSnapshot().draft !== draft) return;
    const mutation = editor.beginSave(record.id);
    if (!mutation) return;
    try {
      const result = await model.change(scope, mutation);
      if (result.status !== 'applied') throw new TaskChangeError('invalid');
      editor.applied(result.receipt, draft);
    } catch (cause) {
      editor.failed(cause instanceof TaskChangeError && cause.kind === 'conflict' ? 'conflict'
        : cause instanceof TaskChangeError && cause.kind === 'uncertain' ? 'uncertain' : 'invalid', cause instanceof TaskChangeError ? cause.detail : undefined);
    }
  };
  const cancel = editor.discard;
  const instant = record.status === 'active' && record.scheduledAt ? displayInstant(record.scheduledAt, locale) : undefined;
  return <>
    <header className={taskManagerCss.detailHeader}>
      <Input type="text" className={taskManagerCss.editName} aria-label={t('detail.name')} value={draft.title} disabled={disabled} onChange={event => editor.edit({ title: event.target.value })}/>
    </header>
    {record.status === 'paused' && <p className={taskManagerCss.detailNotice} role="status">{t('task.paused-note')}</p>}
    {record.status === 'ended' && <p className={taskManagerCss.detailNotice} role="status">{t('rule.ended')}</p>}
    {instant && <div className={taskManagerCss.nextRun}><span>{t('detail.nextRun')}</span><span>{record.scheduledAtLocal ?? instant.absolute} · {record.timezone} ({instant.relative})</span></div>}
    <TaskFields draft={draft} record={record} disabled={disabled} unsafe={baseline.unsafeArguments} change={change => editor.edit(change)}/>
    {record.lastError && <p className={taskManagerCss.detailNotice} role="alert">{record.lastError.code} · {record.lastError.message}</p>}
    {incoming && <section className="mt-4 p-3.5 rounded-xl border border-destructive/35 bg-destructive/6 flex flex-col gap-2 text-xs text-foreground" role="alert">
      <p className="m-0 text-destructive-foreground font-medium">{t('edit.conflict')}</p><strong>{t('edit.latest')}</strong><p className="m-0">{incoming.values.title}</p>
      <pre className={schedCss.savedVersion}>{incoming.unsafeArguments ? t('content.unsafe-saved') : incoming.values.content}</pre>
      <div className={schedCss.inlineActions}><Button variant="outline" size="sm" onClick={cancel}>{t('edit.use-latest')}</Button><Button variant="outline" size="sm" onClick={editor.rebase}>{t('edit.keep-edits')}</Button></div>
    </section>}
    {editor.dirty && <footer className={taskManagerCss.saveFooter}>
      <div className={taskManagerCss.saveNotice}>{t('edit.unsaved')}</div>
      {(validation || error) && <p className={taskManagerCss.saveFailure} role="alert">{validation ?? t(error === 'conflict' ? 'edit.conflict' : error === 'uncertain' ? 'edit.uncertain' : 'edit.invalid')} {detail}</p>}
      <div className={schedCss.inlineActions}>
        <Button variant="ghost" size="sm" disabled={saving} onClick={cancel}>{t('action.cancel')}</Button>
        <Button variant="default" size="sm" disabled={disabled || 'error' in prepared || !Object.keys(prepared.patch).length || !!incoming} onClick={() => void save()}>{t(saving ? 'action.saving' : 'action.save')}</Button>
      </div>
    </footer>}
  </>;
}
