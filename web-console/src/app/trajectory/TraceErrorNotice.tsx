import { formatTraceError, type TraceReadErrorKind } from '../../client/trace-errors';
import { useTranslation } from '../../locale/react';
import { Button } from '@/components/ui/button';
import { trajectoryCss } from './trajectoryCss';

export interface TraceErrorNoticeProps {
  readonly error: unknown;
  readonly errorKind?: TraceReadErrorKind;
  readonly onRetry?: () => void;
  readonly retryLabel?: string;
  readonly summaryOverride?: string;
  readonly className?: string;
  readonly compact?: boolean;
}

export function TraceErrorNotice({
  error,
  errorKind,
  onRetry,
  retryLabel,
  summaryOverride,
  className,
  compact = false,
}: TraceErrorNoticeProps) {
  const tx = useTranslation();
  const formatted = formatTraceError(error, tx, errorKind);
  const summary = summaryOverride ?? formatted.summary;
  const showDetail = Boolean(formatted.detail && formatted.detail !== summary);
  const role = formatted.kind === 'offline' ? 'status' : 'alert';
  const rootClass = className ?? `${trajectoryCss.noPayload} ${formatted.kind === 'offline' ? '' : trajectoryCss.error}`.trim();

  return (
    <div role={role} className={rootClass} data-trace-error-kind={formatted.kind}>
      <span>{summary}</span>
      {onRetry && formatted.retryable && (
        <>
          {' '}
          {compact ? (
            <button type="button" className={trajectoryCss.action} onClick={onRetry}>
              {retryLabel ?? tx('interactions:interactions.retry-details')}
            </button>
          ) : (
            <Button variant="ghost" size="sm" onClick={onRetry}>
              {retryLabel ?? tx('interactions:interactions.retry-details')}
            </Button>
          )}
        </>
      )}
      {showDetail && (
        <details className="mt-1">
          <summary className="cursor-pointer">{tx('trajectory:error.technical-details')}</summary>
          <pre className={trajectoryCss.sourceBlockContent}>{formatted.detail}</pre>
        </details>
      )}
    </div>
  );
}
