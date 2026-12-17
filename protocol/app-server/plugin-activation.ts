import type { PluginInventoryEntry, PluginPackageLayer, PluginSourceSelector } from './v97.ts';

export function packageEnabled(layer: PluginPackageLayer | null | undefined): boolean {
  return layer?.enabled ?? !layer?.disabled_resources?.includes('package');
}

/** A Workspace pause must not acquire the inherited source, permissions or hook authority. */
export function packageActivation(entry: PluginInventoryEntry, enabled: boolean, reference?: PluginSourceSelector | null): PluginPackageLayer | null {
  if (entry.relationship === 'inherited' || entry.authored?.enabled == null && entry.authored?.disabled_resources?.includes('package')) {
    const local = new Set(entry.authored?.disabled_resources);
    if (enabled) local.delete('package');
    else local.add('package');
    return local.size ? { disabled_resources: [...local].sort() } : null;
  }
  return {
    ...(entry.disabled_resources?.length && { disabled_resources: entry.disabled_resources }),
    ...entry.authored, enabled, ...(reference && { reference }),
  };
}
