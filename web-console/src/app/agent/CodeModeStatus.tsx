import { useTranslation } from '../../locale/react';
import { blockCss } from '../../presentation/agent/blockCss';
import type { ToolCardView } from '../../presentation/agent/ToolCard';
import { formatDuration } from './token-format';

export function CodeModeStatus({ state, label, duration }: {
  state: ToolCardView['state']; label: string; duration?: string | number | null;
}) {
  const tx = useTranslation();
  const exact = duration == null ? undefined : tx('tools:code-mode.duration', { duration });
  const color = state === 'failure' ? 'text-destructive-foreground'
    : state === 'cancelled' || state === 'uncertain' ? 'text-warning-foreground' : '';
  return <span className={`${blockCss.row} ${blockCss.rowText} max-w-2/3 shrink-0 gap-2`}>
    <span className={`truncate ${color}`} title={label}>{label}</span>
    {exact && <span className="truncate tabular-nums" title={exact}>
      {Number(duration) >= 1000 ? formatDuration(Number(duration), tx) : exact}
    </span>}
  </span>;
}
