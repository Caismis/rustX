import { useRef } from 'react';
import type { AgentInspection, SourceExposure, SourceScope, ToolSelectionDocument } from '../../../../../protocol/app-server/v104';
import { useTranslation } from '../../../locale/react';
import { Choice, ConfirmAction } from '../primitives/aria';

export type Mode = NonNullable<ToolSelectionDocument['mode']>;
type Native = NonNullable<ToolSelectionDocument['native']>;
const builtins = ['read', 'write', 'edit', 'grep', 'find', 'ls', 'bash', 'ask_user_question', 'present'];
export const groups = {
  todo: ['todo_write'],
  goal: ['get_goal', 'create_goal', 'update_goal'],
  scheduler: ['schedule_create', 'schedule_edit', 'schedule_list', 'schedule_view'],
};
export type Group = keyof typeof groups;
export const extensions = Object.keys(groups) as Group[];
export const automatic = {
  code_mode: ['codemode'],
  jobs: ['job_list', 'job_output', 'job_kill'],
  agents: ['subagent', 'list_agents', 'send_message', 'wait_agent', 'interrupt_agent'],
  mcp_resources: ['list_mcp_resources', 'list_mcp_resource_templates', 'read_mcp_resource'],
};
export const dependencies = Object.keys(automatic) as (keyof typeof automatic)[];
export function matches(query: string, ...names: string[]) {
  return names.some(name => name.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase()));
}

export function ModeField({ value, change, hideLabel }: { hideLabel?: boolean; value: Mode; change: (mode: Mode) => void }) {
  const tx = useTranslation();
  return <Choice hideLabel={hideLabel} label={tx('settings:tools-page.mode')} value={value} onChange={change}
    options={(['direct', 'hybrid', 'code_only'] as const).map(key => [key, tx(`settings:tools-page.${key}`)] as const)}
    description={tx(`settings:tools-page.mode-${value}`)} />;
}

export function previewRoute(mode: Mode, exposure: SourceExposure) {
  if (exposure === 'disabled') return 'disabled';
  if (mode === 'direct') return exposure === 'direct' ? 'direct' : 'conflict';
  return mode === 'hybrid' && exposure === 'direct' ? 'both' : 'script';
}

export function RoutePreview({ mode, before, exposure, name }: { mode: Mode; before?: ReturnType<typeof previewRoute>; exposure: SourceExposure; name?: string }) {
  const tx = useTranslation();
  const route = previewRoute(mode, exposure);
  if ((!before || before === route) && route !== 'conflict' && !(mode === 'code_only' && exposure === 'direct')) return null;
  return <span className="text-xs text-muted-foreground wrap-anywhere">{name && <><code>{name}</code> · </>}{before && before !== route && <>{tx(`settings:tools-page.route-${before}`)} → </>}{tx(`settings:tools-page.route-${route}`)}</span>;
}

export function nativeMatches(query: string, tx: ReturnType<typeof useTranslation>, root = true) {
  const rows = [...builtins, ...(root ? extensions : ['todo'])];
  return rows.filter(name => {
    const group = extensions.find(key => key === name);
    return matches(query, name, ...(group ? [tx(`settings:owner.${group}`), tx('settings:native-extensions.native-extensions'), ...groups[group]] : [tx('settings:owner.builtin')]));
  });
}

export function NativeFields({ value, change, scope, inherited = {}, query = '', mode, saved, authored, focus, inspection }: {
  value: Native; change: (next: Native) => void; scope?: SourceScope; inherited?: Native; query?: string;
  mode: Mode; saved?: Mode; authored?: Native; focus?: string; inspection?: AgentInspection | null;
}) {
  const tx = useTranslation();
  const visible = nativeMatches(query, tx, !!scope);
  return <div className="grid min-w-0 gap-3">
    {(['builtin', 'extensions'] as const).map(section => {
      const items = visible.filter(name => builtins.includes(name) === (section === 'builtin'));
      if (!items.length) return null;
      return <section key={section} className="min-w-0 divide-y divide-border">
        <h3 className="m-0 pb-2 text-sm font-medium">{tx(section === 'builtin' ? 'settings:owner.builtin' : 'settings:native-extensions.native-extensions')}</h3>
        {items.map(name => {
          const group = extensions.find(key => key === name);
          const lower = inherited[name] ?? 'disabled';
          const exposure = value[name] ?? lower;
          const update = (next?: SourceExposure) => {
            const draft = { ...value };
            if (next) draft[name] = next;
            else delete draft[name];
            change(draft);
          };
          const route = inspection?.routes.native[group ? groups[group][0] : name];
          return <div key={name} id={`tool-${name}`} tabIndex={-1} className="flex flex-wrap items-center justify-between gap-2 py-2 [overflow-wrap:anywhere]">
            <div className="grid min-w-0 flex-[1_1_12rem] gap-1">
              {group ? <details open={focus === name || (!!query && matches(query, ...groups[group]))}>
                <summary className="cursor-pointer text-sm font-medium">{tx(`settings:owner.${group}`)}</summary>
                <code className="text-xs">{groups[group].join(', ')}</code>
              </details> : <code className="text-[13px]">{name}</code>}
              {scope && <span className="text-xs text-muted-foreground">{value[name] ? tx(scope === 'workspace' ? 'resources:scope.workspace' : 'resources:scope.global')
                : inherited[name] ? tx('resources:source-policy.inherits') : tx('settings:copy.native-default')}</span>}
              {group && <span className="text-xs text-muted-foreground">{tx(`settings:tools-page.${group}-help`)}</span>}
              <RoutePreview mode={mode} before={saved && previewRoute(saved, authored?.[name] ?? lower)} exposure={exposure} />
              {route && route.configured === exposure && saved === mode && route.direct !== 'allowed' && route.script !== 'allowed' && exposure !== 'disabled' && !(mode === 'direct' && exposure === 'code_mode') && <span className="text-xs">{tx(`settings:route.${mode === 'direct' ? route.direct : route.script}`)}</span>}
            </div>
            <div className="flex max-w-full flex-wrap items-center gap-2">
              {scope && value[name] && <ResetEntry name={name} lower={lower} reset={() => update()} />}
              <Choice<SourceExposure> hideLabel label={tx('settings:tools-page.exposure', { name })} value={exposure}
                options={(['direct', 'code_mode', 'disabled'] as const).map(key => [key, tx(`resources:source-policy.${key}`)] as const)} onChange={update} />
            </div>
          </div>;
        })}
      </section>;
    })}
  </div>;
}

function ResetEntry({ name, lower, reset }: { name: string; lower: SourceExposure; reset: () => void }) {
  const tx = useTranslation();
  const settle = useRef<HTMLDivElement>(null);
  const label = tx('settings:tools-page.reset', { name, value: tx(`resources:source-policy.${lower}`) });
  return <div ref={settle} tabIndex={-1}><ConfirmAction tone="restore" label={label} triggerText={tx('settings:tools-page.reset-action')}
    title={label} description={tx('settings:tools-page.reset-help')} confirm={tx('settings:tools-page.reset-action')} settle={settle} onConfirm={reset} /></div>;
}
