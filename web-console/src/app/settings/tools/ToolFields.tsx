import type { SourceExposure, ToolSelectionDocument } from '../../../../../protocol/app-server/v105';
import { useTranslation } from '../../../locale/react';
import { Choice } from '../primitives/aria';

export type Mode = NonNullable<ToolSelectionDocument['mode']>;
type Native = NonNullable<ToolSelectionDocument['native']>;
const builtins = ['read', 'write', 'edit', 'grep', 'find', 'ls', 'bash', 'ask_user_question', 'present'];
export const childTools = [...builtins, 'todo'];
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

function RoutePreview({ mode, exposure }: { mode: Mode; exposure: SourceExposure }) {
  const tx = useTranslation();
  const route = previewRoute(mode, exposure);
  if (route !== 'conflict' && !(mode === 'code_only' && exposure === 'direct')) return null;
  return <span className="text-xs text-muted-foreground wrap-anywhere">{tx(`settings:tools-page.route-${route}`)}</span>;
}

export function NativeFields({ value, change, mode }: {
  value: Native; change: (next: Native) => void; mode: Mode;
}) {
  const tx = useTranslation();
  return <div className="grid min-w-0 gap-3">
    {([builtins, ['todo']]).map(items => <section key={items[0]} className="min-w-0 divide-y divide-border">
      <h3 className="m-0 pb-2 text-sm font-medium">{tx(items === builtins ? 'settings:owner.builtin' : 'settings:native-extensions.native-extensions')}</h3>
      {items.map(name => {
        const exposure = value[name] ?? 'disabled';
        return <div key={name} id={`tool-${name}`} tabIndex={-1} className="flex flex-wrap items-center justify-between gap-2 py-2 [overflow-wrap:anywhere]">
          <div className="grid min-w-0 flex-[1_1_12rem] gap-1">
            {name === 'todo' ? <>
              <details>
                <summary className="cursor-pointer text-sm font-medium">{tx('settings:owner.todo')}</summary>
                <code className="text-xs">{/* i18n-raw: native method name */ 'todo_write'}</code>
              </details>
              <span className="text-xs text-muted-foreground">{tx('settings:tools-page.todo-help')}</span>
            </> : <code className="text-[13px]">{name}</code>}
            <RoutePreview mode={mode} exposure={exposure} />
          </div>
          <Choice<SourceExposure> hideLabel label={tx('settings:tools-page.exposure', { name })} value={exposure}
            options={(['direct', 'code_mode', 'disabled'] as const).map(key => [key, tx(`resources:source-policy.${key}`)] as const)}
            onChange={next => change({ ...value, [name]: next })} />
        </div>;
      })}
    </section>)}
  </div>;
}
