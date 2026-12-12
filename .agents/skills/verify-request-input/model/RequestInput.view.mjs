export const title = 'When a request first uses compressed input';

export function state(v) {
  if (v.boundaries.length) return 'Request started with compressed input';
  if (v.pending.compact) return 'Compressed input prepared';
  return { generating: 'Generating summary', ready: 'Summary ready', discarded: 'Summary discarded', installed: 'Checkpoint installed' }[v.operation];
}

export function step(action, from, to) {
  if (action === 'Commit') return 'Start request';
  if (action === 'Cancel') return 'Cancel before start';
  if (action === 'Reopen') return 'Reopen store';
  return { PublishReady: 'Finish summary', Discard: 'Discard unused summary', Install: 'Install checkpoint', Prepare: 'Prepare request' }[action] ?? action;
}
