export const title = 'When can a cancelled MCP request report its outcome?';

export function state({ s }) {
  if (s.reported !== 'pending') return s.reported === 'observed' ? 'Report remote answer' : 'Report unknown outcome';
  if (s.decision !== 'pending') return s.phase === 'released' ? 'Ready to report' : 'Wait for local release';
  if (s.cancelled) return 'Check for a correlated response';
  return { waiting: 'Await dispatch', dispatch: 'Outbound send owns request', http: 'HTTP owns request', released: 'Local request released' }[s.phase];
}

export function step(action, from, to) {
  if (action === 'BeginDispatch') return to.s.phase === 'released' ? 'Refuse dispatch' : 'Accept outbound send';
  return { Admit: 'Register invocation', RegisterPost: 'Transfer ownership', Release: 'Drop local owner',
    NoFurtherDispatch: 'Close outbound transport', Cancel: 'Cancel invocation', Decide: 'Resolve response race',
    Report: 'Publish outcome' }[action] ?? action;
}
