import type { ScheduleValue } from '../../../../protocol/app-server/v102';
import { useLocale } from '../../locale/react';
import { useTaskCopy } from './copy';
import { displayInstant } from './timing';
import { schedCss } from './schedCss';

export function TaskRuns({ record }: { record: ScheduleValue }) {
  const t = useTaskCopy(), locale = useLocale().active;
  const receipt = record.lastDelivery;
  return <section className="mt-4 text-sm wrap-anywhere">
    {record.lastError && <p role="alert">{record.lastError.code} · {record.lastError.message}</p>}
    {!receipt ? <p>{t('delivery.empty')}</p> : <>
      <p>{t('records.latest-only')}</p>
      <dl className={schedCss.technicalList}>
        <dt>{t('delivery.scheduled')}</dt><dd>{displayInstant(receipt.scheduledAt, locale).absolute}</dd>
        <dt>{t('delivery.admitted')}</dt><dd>{displayInstant(receipt.deliveredAt, locale).absolute}</dd>
        <dt>{t('delivery.target')}</dt><dd>{receipt.targetSessionId}</dd>
        <dt>{t('delivery.occurrence')}</dt><dd>{receipt.occurrenceId}</dd>
      </dl>
    </>}
  </section>;
}
