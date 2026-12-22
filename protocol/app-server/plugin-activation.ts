import type { PluginInventoryEntry, PluginPackageLayer, PluginSourceSelector } from './v103.ts';

export function packageEnabled(layer: PluginPackageLayer | null | undefined): boolean {
  return layer?.root?.enabled ?? layer?.enabled ?? !layer?.disabled_resources?.includes('package');
}

/** A Workspace pause must not acquire the inherited source, permissions or hook authority. */
export function packageActivation(entry: PluginInventoryEntry, enabled: boolean, reference?: PluginSourceSelector | null): PluginPackageLayer | null {
  const current = entry.root ?? entry.authored?.root;
  const root = { enabled, code_mode: current?.code_mode ?? false };
  if (entry.relationship === 'inherited' || entry.authored?.enabled == null && entry.authored?.disabled_resources?.includes('package')) {
    const local = entry.authored?.disabled_resources?.filter(key => key !== 'package');
    return { root, ...(local?.length && { disabled_resources: local }) };
  }
  return {
    ...(entry.disabled_resources?.length && { disabled_resources: entry.disabled_resources }),
    ...entry.authored, enabled: true, root, ...(reference && { reference }),
  };
}
