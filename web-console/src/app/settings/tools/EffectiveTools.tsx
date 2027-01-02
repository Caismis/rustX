import type { AgentInspection, ExecutionPermissionMode, WorkflowAgentInspection } from '../../../../../protocol/app-server/v109';
import { useTranslation } from '../../../locale/react';

type Route = AgentInspection['routes']['native'][string];
const modes = ['plan', 'automatic', 'full_access'] as const;

function PermissionSummary({ permissions, origins, origin }: {
  permissions: NonNullable<Route['permissions']>; origins?: Route['permission_origins']; origin?: WorkflowAgentInspection['permission_origin'];
}) {
  const tx = useTranslation();
  return <div className="flex flex-wrap gap-x-4 gap-y-1">
    {modes.map(key => {
      const owner = origins?.[key] ?? origin;
      return <span key={key}>{tx(key === 'full_access' ? 'settings:permission.full-access' : `settings:permission.${key}`)} · {tx(`settings:permission.${permissions[key]}`)}
        {owner && ` (${tx(`settings:origin.${owner}`)})`}</span>;
    })}
  </div>;
}

/** Display only the native decision for this principal and cut. In particular,
 * opening a pending source never requests its catalog. */
export function EffectiveTools({ inspection, mode, workflow, context = 'saved' }: {
  workflow?: WorkflowAgentInspection; inspection?: AgentInspection | null; mode?: ExecutionPermissionMode | null; context?: 'saved' | 'instance' | 'workflow';
}) {
  const tx = useTranslation();
  const routes = inspection?.routes;
  const declarations = context === 'instance' ? inspection?.declared_direct : undefined;
  const modeLabel = (key: ExecutionPermissionMode) => tx(key === 'full_access' ? 'settings:permission.full-access' : `settings:permission.${key}`);
  const rows = (tools: Record<string, Route>) => Object.entries(tools).map(([name, route]) => {
    const declaredName = tools === routes?.native ? name : tools === routes?.registered
      ? inspection?.tools.find(tool => tool.id === name)?.name : undefined;
    return (
      <li key={name} className="grid min-w-0 gap-1 border-t border-border py-2 text-xs [overflow-wrap:anywhere]">
        <div className="flex flex-wrap items-baseline gap-2">
          <code className="text-[13px] font-medium text-foreground">{name}</code>
          <span>{tx(`settings:owner.${route.owner}`)} · {route.configured && <>{tx(`resources:source-policy.${route.configured}`)} · </>}{tx(`settings:origin.${route.origin}`)}</span>
        </div>
        <div className="flex flex-wrap gap-x-4 gap-y-1 text-foreground">
          <span>{tx('resources:source-policy.direct')} · {tx(`settings:route.${route.direct}`)}</span>
          <span>{tx('resources:source-policy.code_mode')} · {tx(`settings:route.${route.script}`)}</span>
        </div>
        {declarations && declaredName && route.direct === 'allowed' && <span>{tx(declarations.includes(declaredName) ? 'settings:tools-page.declared'
          : route.script === 'allowed' ? 'settings:tools-page.pending-script' : 'settings:tools-page.pending-direct')}</span>}
        {route.permissions && <PermissionSummary permissions={route.permissions} origins={route.permission_origins} />}
      </li>
    );
  });
  return <details className="min-w-0 rounded-lg border border-border p-3 text-muted-foreground">
    <summary className="cursor-pointer text-sm font-medium text-foreground">{tx(context === 'instance' ? 'settings:tools-page.current' : `settings:tools-page.${context}`)}</summary>
    {context === 'saved' && routes && <p className="my-2 text-xs">{tx('settings:tools-page.boundary')}</p>}
    {context === 'instance' && <p className="my-2 text-xs [overflow-wrap:anywhere]">{declarations
      ? <>{tx('settings:tools-page.declared')} · <code>{declarations.join(', ') || tx('settings:tools-page.none')}</code></>
      : tx('settings:tools-page.unknown')}</p>}
    {inspection && <p className="my-2 text-xs">{tx(`settings:tools-page.terminal-${inspection.terminal}`)}</p>}
    {mode && <p className="my-2 text-xs">{tx('settings:tools-page.approval-mode')} · {modeLabel(mode)}</p>}
    {workflow?.permissions && <div className="my-2 text-xs">
      <strong>{tx('settings:tools-page.entry')}</strong>
      <PermissionSummary permissions={workflow.permissions} origin={workflow.permission_origin} />
    </div>}
    {routes ? <>
      <ul className="m-0 list-none p-0">{rows(routes.native)}</ul>
      <ul className="m-0 list-none p-0">{rows(routes.registered)}</ul>
      {Object.entries(routes.sources).map(([id, source]) => {
        const binding = source.binding;
        return <section key={id} className="mt-2 grid gap-1 text-xs [overflow-wrap:anywhere]">
          <h4 className="m-0 text-sm font-medium text-foreground"><code>{id}</code> · {tx(`resources:source-policy.${source.exposure}`)} · {tx(`settings:route.${source.status}`)}</h4>
          {binding && <span>{binding.binding} · {binding.reference.source.scope} {binding.reference.release.kind === 'version' && binding.reference.release.version}</span>}
          {!id.startsWith('python:') && <ul className="m-0 list-none p-0">{rows({ [tx('settings:tools-page.mcp_resources')]: source.resources })}</ul>}
          <ul className="m-0 list-none p-0">{rows(source.resource_tools)}</ul>
          <ul className="m-0 list-none p-0">{rows(source.tools)}</ul>
        </section>;
      })}
    </> : <p className="text-xs">{tx('settings:tools-page.no-inspection')}</p>}
  </details>;
}
