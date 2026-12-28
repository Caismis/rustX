import type { AgentInspection } from '../../../protocol/app-server/v106.ts';

const dependencies = 'Derived Tools · Background Bash requires all Job controls. Agent controls follow admitted profiles. MCP resource access is independent of tool selection.';

/** These are native route decisions. A visible route never implies approval. */
export function effectiveTools(agent: AgentInspection | null | undefined, boundary: string, mode?: string | null): string {
  if (!agent) return `${boundary}\nEffective Tools unavailable for this admission.`;
  const { routes, tool_selection: selection } = agent;
  type Route = typeof routes.native[string];
  function row(name: string, route: Route): string {
    const policy = route.permissions ? ` · permissions ${JSON.stringify(route.permissions)} · origins ${JSON.stringify(route.permission_origins)}` : '';
    return `${name} · ${route.owner} · ${route.configured ?? 'automatic'} (${route.origin}) · direct ${route.direct} · script ${route.script}${policy}`;
  }
  const lines = [boundary, `Approval mode · ${mode ?? 'assigned at admission'} · invocation can still require approval or domain authorization.`,
    `Code Mode · ${selection.mode ?? 'native default'}`, `Builtin Tools · ${JSON.stringify(selection.native ?? {})}`,
    `Terminal · ${agent.terminal}`, dependencies, `Committed Direct declarations · ${agent.declared_direct?.join(', ') ?? 'unknown'}`,
    'Supervision uses Direct in direct mode and scripts in hybrid and code_only.',
    ...Object.entries(routes.native).map(([name, route]) => row(name, route)),
    ...Object.entries(routes.registered).map(([name, route]) => row(name, route)),
    'Extensions', ...agent.plugins.map(plugin => `${plugin.identity} · ${plugin.active ? 'active' : 'off'} · ${Object.entries(routes.native).filter(([, route]) => route.owner === plugin.identity).map(([name]) => name).join(', ') || 'context only'}`),
    `Skills · ${agent.skills.map(skill => skill.name).join(', ') || 'none'}`,
    'External Sources · /plugins manages package bindings. Server permissions belong to /settings … tools permissions.',
  ];
  for (const [id, source] of Object.entries(routes.sources)) {
    const policy = selection.sources && Object.hasOwn(selection.sources, id) ? selection.sources[id] : undefined;
    lines.push(`${id} · ${source.exposure} · direct ${source.status} · script ${source.script} · demand ${source.demand} · ${source.binding ? JSON.stringify(source.binding) : 'standalone'}`,
      `  Source · ${policy ? JSON.stringify(policy) : 'unselected'}`, `  ${row('Resources', source.resources)}`);
    for (const [name, route] of Object.entries(source.resource_tools)) lines.push(`  ${row(name, route)}`);
    for (const [name, route] of Object.entries(source.tools)) lines.push(`  ${row(JSON.stringify(name), route)}`);
  }
  if (agent.diagnostics.length) lines.push(JSON.stringify(agent.diagnostics, null, 2));
  return lines.join('\n');
}
