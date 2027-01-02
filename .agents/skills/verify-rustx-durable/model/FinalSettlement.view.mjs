export const title = 'Final Model Settlement (settle_model_turn)';

export const colors = {
  idle: 'blue',
  staging: 'yellow',
  settled: 'teal',
  recovered: 'purple',
};

function outcomeLabel(boundary) {
  if (boundary === 'workflow_message') return 'workflow';
  return boundary === 'attempt_completed' ? 'terminal' : 'continuation';
}

export function state(v) {
  if (v.durableC) {
    const kind = outcomeLabel(v.durableBoundary);
    if (v.retryRejected) {
      return `Settled (${kind}), retry blocked`;
    }
    return v.tx === 'idle'
      ? `Reopened after commit (${kind})`
      : `Committed (${kind})`;
  }
  switch (v.tx) {
    case 'declined':
      return 'Known outcome without acceptance';
    case 'idle':
      return v.durableP ? 'Workflow outcome known' : v.prefix ? 'Prefix saved' : 'Unsettled on disk';
    case 'rolled_back':
      return 'Rolled back after fault';
    case 'in_provider':
      return 'Tx started';
    case 'in_canonical_c':
      return 'Staged provider completion (P)';

    case 'in_boundary':
      return 'Staged canonical output (C)';
    case 'ready_commit':
      return 'Ready for SQLite COMMIT';
    default:
      return v.tx;
  }
}

export function group(v) {
  if (v.durableC) return v.tx === 'idle' ? 'recovered' : 'settled';
  if (v.tx === 'idle' || v.tx === 'rolled_back') return 'idle';
  return 'staging';
}

export function step(action, _from, to) {
  if (action.startsWith('BeginSettlement')) return 'open settlement transaction';
  switch (action) {
    case 'WriteProviderP':
      return 'stage provider completion (P)';
    case 'KnownOutcome':
      return 'workflow records provider outcome';
    case 'TimerCheckpoint':
      return 'timer saves prefix';
    case 'WriteCanonicalC':
      return 'stage canonical assistant (C)';
    case 'WriteBoundary':
      return 'stage turn boundary';
    case 'FaultRollback':
      return 'fault rolls back transaction';
    case 'CommitTx':
      return `SQLite COMMIT (${outcomeLabel(to.durableBoundary)})`;
    case 'CrashAndReopen':
      return to.durableC ? 'process crash and reopen' : 'crash rolls back uncommitted tx';
    case 'RejectDuplicateRetry':
      return 'duplicate settlement rejected';
    case 'Done':
      return null;
    default:
      return action;
  }
}
