export const title = 'From frozen summary sources to the first adopting request';
export function state(v) {
  if (v.phase === 'generating') return v.format === 'native' ? 'Summarizing with schema' : 'Summarizing with prompt';
  return { capture: 'History selected', ready: 'Summary ready', granted: 'Commit authorized', installed: 'Checkpoint installed', started: 'Request uses checkpoint', cancelled: 'Cancelled', failed: 'Failed' }[v.phase];
}
export function step(action) {
  return { Freeze: 'Freeze sources', Recover: 'Retry with prompt', Accept: 'Accept last fragment', Fail: 'Reject candidate', Cancel: 'Cancel', Grant: 'Validate and authorize', Install: 'Keep current tail', Start: 'Commit request start' }[action] ?? action;
}
