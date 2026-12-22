import type { PluginComponent, PluginDiagnostic, PluginInventoryEntry, PluginRef, PluginProvenance } from '../../../protocol/app-server/v103.ts';
import type { PluginInventory } from '../app-server/plugins.ts';
import type { PresentationState } from './state.ts';
import { sanitizeField } from '../sanitize.ts';

export function referenceLabel(ref: PluginRef): string {
  const { scope, authority, binding } = ref.source;
  const version = ref.release.kind === 'version' ? ref.release.version : 'unversioned';
  return sanitizeField(`${ref.name} ${version} · ${scope}/${binding} · ${authority}`);
}

export function pluginOrigin(plugin: PluginProvenance): string {
  return `Plugin ${sanitizeField(plugin.binding)} · ${referenceLabel(plugin.reference)}`;
}

export function skillPlugin(state: PresentationState, skill: { name: string; location: string }) {
  const origins = state.resources.inspection?.skills ?? state.pluginSkillOrigins;
  return origins?.find(item => item.name === skill.name && item.location === skill.location)?.plugin;
}

export function pluginRow(entry: PluginInventoryEntry): string {
  const ref = entry.effective_ref ?? entry.installation;
  const origin = ref ? `${ref.source.scope}/${ref.source.binding} · ${ref.source.authority}` : entry.owner ?? 'origin unknown';
  const name = entry.metadata?.name;
  return sanitizeField([name && name !== entry.binding ? `${name} (${entry.binding})` : entry.binding,
    entry.metadata?.version ?? (entry.metadata ? 'unversioned' : 'version unknown'),
    entry.relationship, entry.desired_enabled ? 'enabled' : 'disabled', origin,
    `application ${entry.application?.state ?? 'unknown'}`].join(' · '));
}

export function diagnosticLabel(item: PluginDiagnostic): string {
  return sanitizeField(`${item.severity} · ${item.code} · ${item.boundary.kind} ${item.relative_location} · ${item.message}`);
}

function componentLines(item: PluginComponent): string[] {
  if (item.kind === 'resource') return [`  ${item.resource} · ${item.name} · ${item.hook_preview?.phase ?? item.description}`];
  if (item.kind === 'mcp') {
    const policy = item.selection;
    const selection = policy ? `${policy.exposure} / ${policy.selection === 'all' ? 'all tools' : policy.selection.join(', ')}`
      : item.selection_mode == null ? 'unavailable' : 'no source policy';
    const summary = `${item.id} · ${item.transport} on ${item.runs_on} · ${item.preparation} · Root Agent ${selection} · ${item.tool_count} tools`;
    return item.preparation_diagnostic ? [summary, item.preparation_diagnostic] : [summary];
  }
  const name = item.kind === 'skill' ? item.name : `${item.exposed_name} (${item.id}/${item.raw_tool})`;
  return [`${name} · ${item.selected == null ? 'selection unknown' : item.selected ? 'selected' : 'not selected'}`];
}

export function pluginDetail(inventory: PluginInventory, entry: PluginInventoryEntry): string {
  const unit = inventory.page.session?.capability_unit;
  const lines = [pluginRow(entry), entry.metadata?.description ?? '',
    `Binding owner · ${entry.owner ?? 'unbound'}`, `Covered scopes · ${entry.shadowed_scopes.join(', ') || 'none'}`,
    `${entry.skill_count} Skills · ${entry.mcp_count} MCP servers`,
    ...(entry.application?.adopted_ref ? [`Adopted · ${referenceLabel(entry.application.adopted_ref)}`] : []),
    ...(unit ? [`Capabilities · ${unit.status}${'diagnostic' in unit ? ` · ${unit.diagnostic}` : ''}`] : []),
    ...(entry.local_override?.kind === 'bind' ? ['Session pins exclude hooks. Restore inheritance to use configured hooks.'] : []),
    ...inventory.references.map(ref => `Installation · ${referenceLabel(ref)}`),
    ...inventory.components.flatMap(item => {
      const key = item.kind === 'skill' ? `skill:${item.raw_name}` : item.kind === 'mcp' ? `mcp:${item.raw_server}`
        : item.kind === 'resource' ? `${item.resource}:${item.name}` : undefined;
      const disabled = (item.kind === 'resource' && item.disabled_by_package)
        || (key && (entry.authored?.disabled_resources?.includes(key) || entry.disabled_resources?.includes(key)));
      return componentLines(item).map(line => disabled ? `${line} · disabled in package` : line);
    }), ...inventory.diagnostics.map(diagnosticLabel), ...inventory.page.diagnostics.map(diagnosticLabel)];
  return lines.filter(Boolean).map(line => sanitizeField(line)).join('\n\n');
}
