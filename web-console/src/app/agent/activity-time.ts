import { useReadSnapshot } from '../useReadSnapshot';
import { relativeTime } from '../../presentation/primitives/relative-time';
import type { Translate } from '../../locale/translation';

export function finishedTime(at: number, now: number, tx: Translate) {
  const { unit, n } = relativeTime(at, now);
  return unit === 'now' ? tx('workspace:time.now') : tx('workspace:time.ago', { t: tx(`workspace:time.${unit}`, { n }) });
}

/** Harness uses whole seconds and at most two adjacent units in task rows. */
export function duration(ms: number, tx: Translate): string {
  const total = Math.max(0, Math.floor(ms / 1000)), seconds = total % 60;
  if (total >= 3600) return tx('common:activity.job-hours', { hours: Math.floor(total / 3600), minutes: Math.floor(total / 60) % 60 });
  if (total >= 60) return tx('common:activity.job-minutes', { minutes: Math.floor(total / 60), seconds });
  return tx('common:activity.job-seconds', { seconds });
}

export function useActivityClock(interval: number) {
  return useReadSnapshot<number>((signal, publish) => {
    publish(Date.now());
    const timer = setInterval(() => publish(Date.now()), interval);
    signal.addEventListener('abort', () => clearInterval(timer), { once: true });
  }, [], interval > 0, interval);
}
