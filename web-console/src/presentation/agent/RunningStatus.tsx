/* Copyright (c) 2026 DeepSeek. MIT. Adapted from Harness; see PROVENANCE.md. */
import { blockCss } from './blockCss';
import { memo, useEffect, useState } from 'react';
import { useTranslation } from '../../locale/react';
import { TextShimmer } from '../primitives/TextShimmer';
import { RunningWhaleTail } from './RunningWhaleTail';
import { chatCss } from './chatCss';

export function useElapsedClock(startTime?: number, holding = false) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (startTime === undefined || holding) return;
    setNow(Date.now());
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [startTime, holding]);
  return now;
}

/** Isolate clock ticks from the transcript; announce activity, not every second. */
export const RunningStatus = memo(function RunningStatus({ startTime, holding = false }: { startTime?: number; holding?: boolean }) {
  const tx = useTranslation();
  const now = useElapsedClock(startTime, holding);
  const seconds = startTime === undefined ? undefined : Math.max(1, Math.floor((now - startTime) / 1000));
  const duration = seconds === undefined ? undefined : seconds < 60
    ? tx('agent:duration.seconds', { n: seconds })
    : tx('agent:duration.minutes-seconds', { m: Math.floor(seconds / 60), s: seconds % 60 });
  const label = duration === undefined ? tx('agent:turn-process.deep-diving') : tx('agent:copy.deep-diving-for-value', { p0: duration });
  return <div className={chatCss.runningCls} data-chat-running data-holding={holding ? '' : undefined} aria-hidden={holding || undefined}>
    {holding ? null : <span className="sr-only" role="status" aria-live="polite" aria-atomic="true">{tx('agent:turn-process.deep-diving')}</span>}
    <span className={chatCss.runningDivider} aria-hidden="true" />
    <span className={chatCss.runningContent}><span className={blockCss.leading}><RunningWhaleTail /></span><TextShimmer active={!holding} className="min-w-0">{label}</TextShimmer></span>
  </div>;
});

/** Waiting or stopping in the running seat: not model work, so no timer,
 * animation or work label. */
export function PausedStatus({ label }: { label: string }) {
  return <div className={chatCss.runningCls} data-chat-running="paused">
    <span className="sr-only" role="status" aria-live="polite" aria-atomic="true">{label}</span>
    <span className={chatCss.runningDivider} aria-hidden="true" />
    <span className={chatCss.runningContent} aria-hidden="true"><span className="min-w-0">{label}</span></span>
  </div>;
}
