import type {
  PluginProvenance, RuntimeClientSnapshot, ResourceFamily, SourceInspection, SourceScope, SourceSettings, WorkflowInspection,
} from '../../../../../protocol/app-server/v105';
type CapabilityInspection = NonNullable<NonNullable<RuntimeClientSnapshot['resources']>['inspection']>;
import { resourceCapability, toolSourceId, type ResourceCapability } from '../../settings/capability';
import type { ExtensionFamily } from '../../settings/projection';

/** How one resource identity relates to the scope currently being edited.
 *
 * These are four different native facts, not four renderings of one:
 *
 * - `authored`   — this scope owns the winning definition, and nothing lost;
 * - `overriding` — this scope's definition shadows a same-name one elsewhere;
 * - `inherited`  — another scope owns it and this scope authors no override;
 * - `shadowed`   — this scope authors one, and a higher-precedence scope's
 *                  definition won. The losing definition is not parsed or
 *                  prepared, and hiding the winner behind it would be a lie. */
export type ExtensionRelationship = 'authored' | 'overriding' | 'inherited' | 'shadowed';

/** Whether native produced an effective value for this identity, and whether
 * this scope can act on it. Every field is an independent native fact: valid
 * is not prepared, prepared is not selected, and selected is not connected. */
export interface ExtensionEntry {
  readonly family: ExtensionFamily;
  readonly name: string;
  /** The scope that owns the winning definition. */
  readonly owner: SourceScope;
  readonly relationship: ExtensionRelationship;
  /** The winning definition's source path. */
  readonly path: string;
  /** The losing same-name definition's path, when native recorded one. */
  readonly shadowed?: string;
  /** Native's own validity verdict for the winning definition, or `undefined`
   * when the native resource inventory has not reported one for this identity
   * yet — which is what a definition this scope has just authored looks like
   * until the next inspection. Unobserved is never rendered as invalid. */
  readonly valid?: boolean;
  readonly plugin?: PluginProvenance | null;
  /** The native preparation status of an MCP or Managed Python source, or the
   * native admission status of a Workflow, exactly as native published it.
   * `undefined` is not a negative status: it is the distinct fact that native
   * published no observation for this identity. It is never inferred from
   * validity and never produced by probing. */
  readonly preparation?: Preparation;
  /** Whether the root/default Agent may use this resource, as the native
   * capability inspection reports it. `undefined` is not "no": it is the
   * distinct fact that native published no root inspection to read it from. */
  readonly selected?: boolean;
  /** The diagnostics native attributes to exactly this identity. A sibling
   * defined in the same file never contributes one. */
  readonly diagnostics: readonly string[];
  readonly capability: ResourceCapability;
}
/** A native preparation or admission status, never a presentation state. */
export type Preparation = SourceInspection['status'] | WorkflowInspection['status'];

function preparationOf(resources: CapabilityInspection, family: ResourceFamily, name: string): Preparation | undefined {
  if (family === 'mcp' || family === 'managed_python') return resources.sources[toolSourceId(family, name)]?.status;
  if (family === 'workflow') return resources.workflows[name]?.status;
  return undefined;
}

function diagnosticsOf(resources: CapabilityInspection, family: ResourceFamily, name: string): readonly string[] {
  return resources.resource_diagnostics
    .filter(item => item.subject.kind === 'resource' && item.subject.family === family && item.subject.name === name)
    .map(item => item.reason);
}

function selectedOf(resources: CapabilityInspection, family: ResourceFamily, name: string): boolean | undefined {
  const main = resources.main;
  if (!main) return undefined;
  if (family === 'skill') return main.skills.some(skill => skill.name === name);
  if (family === 'agent') return main.agents.includes(name);
  if (family === 'workflow') return main.workflows.includes(name);
  const id = toolSourceId(family, name);
  const sources = main.tool_selection.sources;
  return !!sources && Object.hasOwn(sources, id) && sources[id].exposure !== 'disabled';
}

/** Only standalone resources have their own management page. Capability
 * pickers still use the full inventory, including installed plugins. */
export function standaloneEntries(source: SourceSettings | undefined, scope: SourceScope, family: ResourceFamily, ownership: 'all' | 'owned' = 'all') {
  return extensionEntries(source, scope, family, ownership).filter(entry => !entry.plugin);
}

/** Every resource identity of one family, with each native fact kept apart.
 *
 * Enumeration is a native fact: `CapabilityInspection.definitions` names the
 * winning scope of every identity, so the browser never merges two authored
 * catalogs, never recomputes precedence and never decides ownership of its own.
 * A shadowed same-name definition is listed as the losing definition it is
 * rather than used to stand in for the winner. */
export function extensionEntries(source: SourceSettings | undefined, scope: SourceScope, family: ResourceFamily, ownership: 'all' | 'owned' = 'all'): readonly ExtensionEntry[] {
  const resources = source?.prospective_resources;
  const capability = resourceCapability(family);
  const inventoried = !resources ? [] : resources.definitions.filter(entry => entry.family === family && (ownership === 'all' || entry.location.scope === scope)).map(entry => {
    const owner = entry.location.scope;
    const relationship: ExtensionRelationship = owner === scope
      ? (entry.location.shadowed ? 'overriding' : 'authored')
      : scope === 'workspace' ? 'inherited' : 'shadowed';
    return {
      family, name: entry.name, owner, relationship,
      path: entry.location.path,
      ...(entry.location.shadowed ? { shadowed: entry.location.shadowed } : {}),
      valid: entry.valid,
      plugin: entry.plugin,
      ...(capability.preparation ? { preparation: preparationOf(resources, family, entry.name) } : {}),
      ...(capability.selection !== 'none' ? { selected: selectedOf(resources, family, entry.name) } : {}),
      diagnostics: diagnosticsOf(resources, family, entry.name),
      capability,
    };
  });
  const named = new Set(inventoried.map(entry => entry.name));
  const authored = authoredDefinitions(source, scope, family).filter(entry => !named.has(entry.name));
  return [...inventoried, ...authored.map(entry => ({
    family, name: entry.name, owner: scope, relationship: 'authored' as const, path: entry.path,
    ...(entry.valid === undefined ? {} : { valid: entry.valid }),
    ...(capability.preparation && resources ? { preparation: preparationOf(resources, family, entry.name) } : {}),
    ...(capability.selection !== 'none' && resources ? { selected: selectedOf(resources, family, entry.name) } : {}),
    diagnostics: entry.diagnostic ? [entry.diagnostic] : [],
    capability,
  }))];
}

function authoredDefinitions(source: SourceSettings | undefined, scope: SourceScope, family: ResourceFamily):
readonly { name: string; path: string; valid?: boolean; diagnostic?: string }[] {
  if (!source) return [];
  if (family === 'mcp') {
    const view = scope === 'user' ? source.user_mcp : source.workspace_mcp;
    if (!view?.authored) return [];
    return Object.keys(view.authored).filter(name => !view.authored?.[name].definition.inherit).map(name => ({ name, path: view.path }));
  }
  if (family === 'agent') {
    return source.agents.filter(entry => entry.scope === scope).map(entry => ({
      name: entry.name, path: entry.source.path,
      ...(entry.source.diagnostic ? { valid: false, diagnostic: entry.source.diagnostic } : {}),
    }));
  }
  return [];
}
