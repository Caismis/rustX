import { useEffect, useRef, useState } from 'react';
import { ChevronRightIcon, ClockIcon } from 'lucide-react';
import type { ScheduleHeader, ScheduledWorkflowRecovery } from '../../../../protocol/app-server/v90';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { useLocale } from '../../locale/react';
import { useTaskCopy, type TaskManagerKey } from './copy';
import { type SchedulerModel, taskKey, taskRef } from './model';
import { displayInstant } from './timing';
import { taskManagerCss } from './taskManagerCss';
import { schedCss } from './schedCss';

export function TaskRuns({ record, model, connected, generation }: { record: ScheduleHeader; model: SchedulerModel; connected: boolean; generation: number }) {
  const t = useTaskCopy(), locale = useLocale().active;
  const receipt = record.last_trigger;
  const start = receipt?.target.type === 'workflow' ? receipt.target.start_id : undefined;
  const identity = JSON.stringify([taskKey(taskRef(record)), start, generation]);
  const [data, setData] = useState<{ identity: string; recovery: ScheduledWorkflowRecovery }>();
  const [loading, setLoading] = useState(false), [error, setError] = useState(false), [busy, setBusy] = useState<'cancel' | 'reconcile'>();
  const owner = useRef({}); const mounted = useRef(true);
  useEffect(() => { mounted.current = true; return () => { mounted.current = false; owner.current = {}; }; }, []);
  const shown = data?.identity === identity ? data.recovery : undefined;
  const read = async (after = '0') => {
    if (!start || !connected) return;
    const ticket = {}; owner.current = ticket;
    setLoading(true); setError(false);
    try {
      const value = await model.recovery(taskRef(record), start, after);
      if (!mounted.current || owner.current !== ticket) return;
      if (!value) { setError(true); return; }
      setData(previous => ({ identity, recovery: { ...value, effects: after === '0' ? value.effects
        : [...(previous?.identity === identity ? previous.recovery.effects : []), ...value.effects].filter((effect, index, effects) => effects.findIndex(row => row.ordinal === effect.ordinal) === index) } }));
    } catch { if (mounted.current && owner.current === ticket) setError(true); }
    finally { if (mounted.current && owner.current === ticket) setLoading(false); }
  };
  useEffect(() => { setBusy(undefined); void read(); return () => { owner.current = {}; }; }, [identity, connected]);
  const manage = async (action: 'cancel' | 'reconcile') => {
    if (!start || !connected || busy) return;
    const ticket = {}; owner.current = ticket;
    setBusy(action); setError(false);
    try {
      const value = await model.manageRun(taskRef(record), start, action);
      if (mounted.current && owner.current === ticket && value) setData({ identity, recovery: value });
    } catch { if (mounted.current && owner.current === ticket) setError(true); }
    finally { if (mounted.current && owner.current === ticket) setBusy(undefined); }
  };
  const status = (value: ScheduledWorkflowRecovery): TaskManagerKey => {
    if (value.start.state.type === 'accepted') return 'records.waiting';
    if (value.start.state.type === 'claimed') return 'records.running';
    if (value.start.state.outcome.type === 'failed') return 'records.failed';
    return ({ completed: 'records.completed', cancelled: 'records.cancelled', timed_out: 'records.timed-out', rejected_before_start: 'records.rejected',
      interrupted: 'records.interrupted', outcome_unknown: 'records.unknown' } as const)[value.start.state.outcome.type];
  };
  if (!receipt) return <p className={taskManagerCss.emptyTitle}>{t('records.empty')}</p>;
  const when = displayInstant(receipt.trigger_id.occurrence_utc, locale);
  return <div className={taskManagerCss.recordsPanel}>
    <article className={taskManagerCss.delivery}>
      <span className={taskManagerCss.deliveryGlyph}><ClockIcon className="size-4" aria-hidden="true" /></span>
      <div className={taskManagerCss.deliveryBody}>
        <header className={taskManagerCss.deliveryHead}>
          <time className={taskManagerCss.deliveryTime} dateTime={receipt.trigger_id.occurrence_utc}>{when.absolute}</time>
          <Badge variant="outline" size="sm">{start ? shown ? t(status(shown)) : t('records.loading') : t('records.queued')}</Badge>
        </header>
        <p className="m-0 text-xs text-muted-foreground">{t('records.latest-only')}</p>
        {!start && <p className={taskManagerCss.detailNotice}>{t('records.trigger-help')}</p>}
        {loading && <p role="status" className="m-0 text-xs text-muted-foreground">{t('records.loading')}</p>}
        {error && <div role="alert" className="flex items-center gap-2"><p className="m-0 text-xs text-destructive-foreground">{t('records.error')}</p><Button variant="outline" size="coss-sm" disabled={loading || !connected} onClick={() => void read()}>{t('action.retry')}</Button></div>}
        {shown && <>
          {shown.start.cancellation_requested_at && <p role="status" className="m-0 text-xs text-muted-foreground">{t('records.cancellation')}</p>}
          {(shown.capacity_blocked || shown.start.recovery_blocked) && <p className={taskManagerCss.detailNotice}>{t('records.blocked')}</p>}
          {shown.start.state.type === 'settled' && shown.start.state.outcome.type === 'outcome_unknown' && <p className="m-0 text-xs text-muted-foreground">{t('records.unknown-detail')}</p>}
          {shown.start.state.type === 'settled' && shown.start.state.outcome.type === 'rejected_before_start' && <p className="m-0 text-xs text-destructive-foreground">{t('records.failed-start')}</p>}
          <div className={schedCss.inlineActions}>
            <Button variant="outline" size="coss-sm" disabled={!connected || !!busy} onClick={() => void manage('reconcile')}>{t(busy === 'reconcile' ? 'records.checking' : 'records.check')}</Button>
            {shown.start.state.type !== 'settled' && <Button variant="destructive-outline" size="coss-sm" disabled={!connected || !!busy || !!shown.start.cancellation_requested_at} onClick={() => void manage('cancel')}>{t(busy === 'cancel' ? 'records.stopping' : 'records.stop')}</Button>}
          </div>
          {!!shown.effects.length && <section><h3 className={schedCss.sectionTitle}>{t('records.operations')}</h3><ul className={schedCss.steps}>{shown.effects.map(effect => <li key={effect.ordinal} className={schedCss.stepItem}>
            <span className="font-mono">{effect.node.node}</span><span className={schedCss.stepStatus}>{t(effect.physical_settlement_proven ? 'records.step-done' : 'records.step-waiting')}</span>
          </li>)}</ul></section>}
          {shown.next_effect_ordinal != null && <div><Button variant="outline" size="coss-sm" disabled={loading || !connected} onClick={() => void read(shown.next_effect_ordinal!)}>{t('records.more')}</Button></div>}
          {shown.result != null && <section><h3 className={schedCss.sectionTitle}>{t('records.result')}</h3><pre className={schedCss.result}>{JSON.stringify(shown.result, null, 2)}</pre></section>}
          <details className={schedCss.technical}>
            <summary className={schedCss.technicalSummary}>
              <ChevronRightIcon className="size-3.5 transition-transform group-open:rotate-90" aria-hidden="true" />
              {t('records.details')}
            </summary>
            <dl className={schedCss.technicalList}>
              <dt>{t('records.run-id')}</dt><dd className={schedCss.technicalValue}>{JSON.stringify(shown.start.run_id)}</dd>
              <dt>{t('records.start-id')}</dt><dd className={schedCss.technicalValue}>{shown.start.id}</dd>
            </dl>
            {shown.start.recovery_blocked && <p className="mt-1.5 mb-0">{shown.start.recovery_blocked}</p>}
            {shown.start.state.type === 'accepted' && shown.start.state.waiting && <p className="mt-1.5 mb-0">{shown.start.state.waiting}</p>}
            {shown.start.state.type === 'settled' && 'reason' in shown.start.state.outcome && <p className="mt-1.5 mb-0">{shown.start.state.outcome.reason}</p>}
            {shown.effects.map(effect => <p key={effect.ordinal} className="mt-1.5 mb-0 font-mono">{effect.node.node} · {effect.owner.type} {effect.diagnostic}</p>)}
          </details>
        </>}
      </div>
    </article>
  </div>;
}
