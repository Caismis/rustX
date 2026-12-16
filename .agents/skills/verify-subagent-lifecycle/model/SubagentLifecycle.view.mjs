export const title = 'Child activation ownership, interruption, and recovery';

export const colors = {
  admission: 'yellow',
  child: 'blue',
  recovery: 'purple',
  released: 'teal',
};

const phases = {
  fresh: 'Awaiting first admission',
  reserved: 'Activation reserved',
  committing: 'Ownership write in progress',
  durable: 'Ownership committed',
  starting: 'Driver gate closed',
  recoveryRollback: 'Recovered reservation awaiting release',
  recoveryTerminal: 'Recovered terminal awaiting release',
  released: 'Activation released',
};

export function state(v) {
  const phase = v.phase[v.last];
  const prefix = v.drainCut ? 'Draining · ' : '';
  if (phase === 'starting' && v.beforeGateCancel.includes(v.last)) {
    return `${prefix}Driver gate closed with cancellation committed`;
  }
  if (phase === 'running') {
    return `${prefix}${v.started.includes(v.last) ? 'Delegation authorized' : 'Gate cancelled without delegation'}`;
  }
  return `${prefix}${phases[phase] ?? phase}`;
}

export function group(v) {
  const phase = v.phase[v.last];
  if (phase === 'released') return 'released';
  if (phase === 'recoveryRollback' || phase === 'recoveryTerminal') return 'recovery';
  if (phase === 'starting' || phase === 'running') return 'child';
  return 'admission';
}

export function step(action, _from, to) {
  const name = action.split('(')[0];
  if (name === 'ReleaseGate') {
    return to.started.includes(to.last) ? 'Authorize delegation' : 'Resolve gate as cancelled';
  }
  const labels = {
    PrepareFirst: 'Reserve the sibling task name',
    Reserve: 'Reserve next activation',
    BeginOwnership: 'Pass ownership cancellation check',
    CommitOwnership: 'Commit ownership fact',
    PublishOwnership: 'Publish Starting registry record',
    BindInterrupt: 'Capture exact activation',
    ApplyInterrupt: 'Apply interrupt to captured activation',
    CloseAdmission: 'Close parent admission',
    DrainCancel: 'Cancel the child for parent drain',
    FinishWithProof: 'Publish terminal or roll back with native proof',
    CrashAndRestore: 'Crash and replay the exact recovery obligation',
    AcquireExactProof: 'Acquire native proof for this activation',
    PublishRelease: 'Commit release and update the recovery owner',
  };
  return labels[name] ?? action;
}
