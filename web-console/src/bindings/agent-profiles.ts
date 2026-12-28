import type { Translate } from '../locale/translation';

export function profileLabel(id: string | undefined, tx: Translate) {
  if (id === undefined) return tx('resources:subagents.default-profile');
  if (!id?.trim()) return tx('resources:subagents.invalid-definition');
  return id === 'explore' ? 'Explore' : id;
}
