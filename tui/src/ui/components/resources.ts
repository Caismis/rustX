import { homedir } from "node:os";
import { isAbsolute, relative, resolve, sep } from "node:path";

import type { PresentationState } from "../../presentation/state.ts";
import { pluginOrigin, skillPlugin } from "../../presentation/plugins.ts";
import { skills } from "../../presentation/selectors.ts";
import { role, style } from "../theme.ts";

/** What the banner needs beyond the projection: where "here" is. */
export interface ResourceBannerContext {
  /** The workspace the runtime was launched against, when the client knows it. */
  workspace?: string;
}

/**
 * The banner, or `""` when the runtime published no resources at all.
 *
 * An empty string is the honest rendering of a runtime with no project
 * instructions, no Skills, and no active Tools; the caller draws nothing
 * rather than an empty frame.
 */
export function renderResourceBanner(
  state: PresentationState,
  context: ResourceBannerContext = {},
): string {
  const sections: string[] = [];

  const contextFiles = (state.resources.context_files ?? []).map((file) =>
    displayPath(file.path, context.workspace),
  );
  if (state.resources.agent_profile) {
    contextFiles.push("agent profile");
  }
  if (contextFiles.length > 0) {
    sections.push(section("Context", contextFiles));
  }

  const skillNames = skills(state).map(skill => {
    const origin = skillPlugin(state, skill);
    return origin ? `${skill.name} (${pluginOrigin(origin)})` : skill.name;
  });
  if (skillNames.length > 0) {
    sections.push(section("Skills", sorted(skillNames)));
  }

  const extensions = state.effectivePlugins;
  if (extensions != null) {
    const scheduler = state.resources.inspection?.main?.plugins.some(plugin => plugin.identity === 'scheduler' && plugin.active);
    const names = [extensions.agent_status && "Agent Status", extensions.todo && "Todo", extensions.goal && "Goal", scheduler && "Scheduler"].filter((name): name is string => typeof name === "string");
    if (names.length) sections.push(section("Extensions", names));
  }
  const inspection = state.resources.inspection;
  if(inspection == null)sections.push(`${style.heading('[Resources]')}\n${role.meta('  Inspection deferred · /observation resources reads bounded native fields')}`);
  const definitions = inspection?.definitions.flatMap(item => item.plugin ? [`${item.name} (${pluginOrigin(item.plugin)})`] : []);
  if (definitions?.length) sections.push(section("Plugin definitions", definitions));
  const main = inspection?.main;
  if (main != null) {
    if (main.agents.length) sections.push(section("Agents", main.agents));
    if (main.agent_controls.length) {
      sections.push(section("Agent controls · derived", main.agent_controls.map((tool) => tool.name)));
    }
    if (main.workflows.length) sections.push(section("Workflows", main.workflows));
  }
  const groups = new Map<string, string[]>();
  for (const tool of state.capabilities.tools ?? []) {
    const origin = tool.origin;
    const label = origin === "builtin" ? "Builtin" : "host" in origin ? [origin.host.namespace, origin.host.name].filter(Boolean).join("/") : "mcp" in origin ? `MCP · ${origin.mcp.server_id}${origin.mcp.plugin ? ` · ${pluginOrigin(origin.mcp.plugin.provenance)}` : ""}` : `Managed Python · ${origin.managed_python.package}`;
    const names = groups.get(label) ?? [];
    names.push(tool.name);
    groups.set(label, names);
  }
  if (groups.size) sections.push(`${style.heading("[Tools]")}\n${[...groups].map(([origin, names]) => `  ${origin}\n    ${names.join(" · ")}`).join("\n")}`);

  return sections.join("\n\n");
}

function section(name: string, items: readonly string[]): string {
  return `${style.heading(`[${name}]`)}\n${role.meta(`  ${items.join(", ")}`)}`;
}

function sorted(items: readonly string[]): string[] {
  return [...items].sort((left, right) => left.localeCompare(right));
}

/**
 * The shortest honest spelling of one absolute path.
 *
 * Workspace-relative wins when the file is inside the workspace, because that
 * is how a reader refers to it. `~` wins next. A path outside both stays
 * absolute: shortening it would need a reference point the reader does not
 * have.
 */
export function displayPath(path: string, workspace?: string): string {
  if (workspace !== undefined && workspace.length > 0) {
    const base = resolve(workspace);
    const relativePath = relative(base, resolve(path));
    if (
      relativePath.length > 0 &&
      !relativePath.startsWith(`..${sep}`) &&
      relativePath !== ".." &&
      !isAbsolute(relativePath)
    ) {
      return relativePath;
    }
  }
  const home = homedir();
  if (home.length > 0 && path.startsWith(`${home}${sep}`)) {
    return `~${path.slice(home.length)}`;
  }
  return path;
}
