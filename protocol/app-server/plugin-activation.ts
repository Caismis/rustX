import type { PluginInventoryEntry, PluginPackageLayer, PluginSourceSelector } from './v110.ts';

export function packageEnabled(layer: PluginPackageLayer | null | undefined): boolean {
  return layer?.enabled ?? !layer?.disabled_resources?.includes('package');
}

/** A Workspace pause must not acquire the inherited source, permissions or hook authority. */
export function packageActivation(entry: PluginInventoryEntry, enabled: boolean, reference?: PluginSourceSelector | null): PluginPackageLayer | null {
  if (entry.relationship === 'inherited' || entry.authored?.enabled == null && entry.authored?.disabled_resources?.includes('package')) {
    const local = entry.authored?.disabled_resources?.filter(key => key !== 'package');
    const disabled_resources = enabled ? local : [...local ?? [], 'package'];
    return disabled_resources?.length ? { disabled_resources } : null;
  }
  return {
    ...(entry.disabled_resources?.length && { disabled_resources: entry.disabled_resources }),
    ...entry.authored, enabled, ...(reference && { reference }),
  };
}
