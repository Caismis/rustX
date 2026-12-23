import { ChevronDownIcon, ChevronRightIcon } from 'lucide-react';
import type { CanonicalMcpTool, McpWrite, ResourcePermissionSet } from '../../../../../protocol/app-server/v104';
import { CatalogIcon } from '../../../presentation/catalog/CatalogIcon';
import { useTranslation } from '../../../locale/react';
import { Badge } from '@/components/ui/badge';
import { UnitForm } from '../../settings/forms/bridge';
import { ResourcePermissionFields, blankResourcePermissions } from '../../settings/forms/ResourcePermissionFields';
import { mcpCss } from './mcpCss';

const presets = ['allow', 'ask', 'deny'] as const;
const modes = ['plan', 'automatic', 'full_access'] as const;
const modeLabels = {
  plan: 'settings:permission.plan',
  automatic: 'settings:permission.automatic',
  full_access: 'settings:permission.full-access',
} as const;
type Approval = { rules: ResourcePermissionSet | null };

export function McpToolCard({ tool, server, authored, revision }: {
  tool: Pick<CanonicalMcpTool, 'name' | 'description' | 'icons' | 'annotations'>;
  server: string;
  authored: McpWrite;
  revision: string;
}) {
  const tx = useTranslation();
  const hints = tool.annotations;
  const claims = [
    hints?.readOnlyHint == null ? null : tx(hints.readOnlyHint ? 'resources:mcp.read-only' : 'resources:mcp.can-write'),
    hints?.destructiveHint == null ? null : tx(hints.destructiveHint ? 'resources:mcp.destructive' : 'resources:mcp.non-destructive'),
    hints?.idempotentHint == null ? null : tx(hints.idempotentHint ? 'resources:mcp.idempotent' : 'resources:mcp.non-idempotent'),
    hints?.openWorldHint == null ? null : tx(hints.openWorldHint ? 'resources:mcp.open-world' : 'resources:mcp.closed-world'),
  ].filter(Boolean);
  const overrides = authored.definition.tools;
  const rules = overrides && Object.hasOwn(overrides, tool.name) ? overrides[tool.name].permissions ?? null : null;
  return <li className={mcpCss.toolCard}>
    <UnitForm<Approval> title={tx('resources:mcp.tool-rule-for', { name: tool.name })} legendHidden
      authored={{ rules }} blank={{ rules: null }} revision={revision}
      draftKey={JSON.stringify(['mcp-tool-rule', server, tool.name])} removable={false}
      saveLabel={tx('resources:mcp.save-tool-rule')}
      mutation={value => {
        if (value === null) return { kind: 'mcp', id: server, authored: null };
        const tools = { ...overrides };
        if (value.rules === null) delete tools[tool.name];
        const nextTools = value.rules === null ? tools : { ...tools, [tool.name]: { permissions: value.rules } };
        return {
          kind: 'mcp', id: server,
          authored: { ...authored, definition: { ...authored.definition, tools: Object.keys(nextTools).length > 0 ? nextTools : undefined } },
        };
      }}>
      {(value, change) => {
        const selected = value.rules;
        const policy = selected === null ? 'inherit'
          : presets.find(preset => modes.every(mode => selected[mode] === preset)) ?? 'custom';
        const effective = selected ?? authored.definition.permissions ?? blankResourcePermissions;
        return <>
          <div className={mcpCss.toolCardHeading}>
            <strong className={`${mcpCss.toolCardName} inline-flex items-center gap-2`}><CatalogIcon icons={tool.icons} />{tool.name}</strong>
            <Badge variant={selected !== null ? 'info' : 'secondary'} size="sm" data-overridden={selected !== null || undefined}>
              {tx(selected === null ? 'resources:mcp.rule-inherited' : 'resources:mcp.rule-overridden')}
            </Badge>
          </div>
          {tool.description && <p className={mcpCss.toolCardDesc}>{tool.description}</p>}
          {claims.length > 0 && <p className={mcpCss.hintCls}>{tx('resources:mcp.server-hints', { hints: claims.join(' · ') })}</p>}
          <label className={mcpCss.policyChoice}>
            <span>{tx('resources:mcp.tool-approval')}</span>
            <div className={mcpCss.nativeSelectWrap}>
              <select className={mcpCss.nativeSelect} value={policy} onChange={event => {
                const next = event.target.value;
                const preset = presets.find(option => option === next);
                if (preset) change({ rules: { plan: preset, automatic: preset, full_access: preset } });
                else if (next === 'inherit') change({ rules: null });
              }}>
                <option value="inherit">{tx('resources:mcp.inherit-server')}</option>
                {presets.map(preset => <option key={preset} value={preset}>{tx(`settings:permission.${preset}`)}</option>)}
                {policy === 'custom' && <option value="custom" disabled>{tx('resources:mcp.custom-rule')}</option>}
              </select>
              <ChevronDownIcon className={mcpCss.nativeSelectIcon} aria-hidden="true" />
            </div>
          </label>
          <dl className={mcpCss.modeSummary}>
            {modes.map(mode => <div key={mode} className={mcpCss.modeCell}>
              <dt className={mcpCss.modeTerm}>{tx(modeLabels[mode])}</dt>
              <dd className={mcpCss.modeValue}>{tx(effective[mode] === 'default' ? 'resources:mcp.built-in-rule' : `settings:permission.${effective[mode]}`)}</dd>
            </div>)}
          </dl>
          <details className={mcpCss.modeDetails}>
            <summary className={mcpCss.optionalSummary}>
              <ChevronRightIcon className="size-3.5 transition-transform group-open:rotate-90" aria-hidden="true" />
              {tx('resources:mcp.per-mode-rules')}
            </summary>
            <p className={`${mcpCss.hintCls} mt-1.5`}>{tx('resources:mcp.custom-rule-help')}</p>
            <div className={mcpCss.modeFields}>
              <ResourcePermissionFields value={effective} change={rules => change({ rules })} />
            </div>
          </details>
        </>;
      }}
    </UnitForm>
  </li>;
}
