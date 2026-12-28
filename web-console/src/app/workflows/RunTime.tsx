import type { WorkflowRunView } from '../../../../protocol/app-server/v106';
import { useTranslation } from '../../locale/react';
import { useElapsedClock } from '../../presentation/agent/RunningStatus';

function duration(seconds: number) {
  const two = (n: number) => String(n).padStart(2, '0');
  return `${Math.floor(seconds / 3600)}:${two(Math.floor(seconds / 60) % 60)}:${two(seconds % 60)}`;
}

export function RunTime({ deadline }: Pick<WorkflowRunView, 'deadline'>) {
  const tx = useTranslation();
  const now = useElapsedClock(deadline?.started_at_millis, deadline?.settled_at_millis != null);
  if (!deadline) return null;
  const elapsed = Math.max(0, (deadline.settled_at_millis ?? now) - deadline.started_at_millis);
  const remaining = Math.max(0, deadline.effective_millis - elapsed);
  return <span className="text-xs tabular-nums text-muted-foreground">
    {tx(deadline.source === 'ancestor' ? 'workflows:run-canvas.ancestor-limit' : 'workflows:run-canvas.workflow-limit', {
      p0: duration(Math.floor(elapsed / 1000)), p1: duration(Math.ceil(remaining / 1000)),
    })}
  </span>;
}
