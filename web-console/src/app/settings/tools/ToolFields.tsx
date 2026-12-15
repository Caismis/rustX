import { memo, useCallback, useContext, useLayoutEffect, useRef } from 'react';
import { FollowingGlobalContext } from '../primitives/following-global';
import type { SourceExposure, ToolSelectionDocument } from '../../../../../protocol/app-server/v93';
import { Checkbox } from '@/components/ui/checkbox';
import { Switch } from '@/components/ui/switch';
import { useTranslation } from '../../../locale/react';
import { Choice } from '../primitives/aria';

type Mode = NonNullable<ToolSelectionDocument['codemode']>;
type Builtins = NonNullable<ToolSelectionDocument['builtin']>;
type Derived = NonNullable<ToolSelectionDocument['derived']>;
type Preference = Exclude<SourceExposure, 'disabled'>;

const builtins = ['read', 'write', 'edit', 'grep', 'find', 'ls', 'bash', 'ask_user_question', 'present'];

export function ModeField({ value, change }: { value: Mode; change: (mode: Mode) => void }) {
  const tx = useTranslation();
  return <Choice label={tx('resources:source-policy.code_mode')} value={value} onChange={change}
    options={[['off', tx('settings:copy.off')], ['on', tx('settings:copy.on')], ['only', tx('settings:tools-page.only')]]}
    description={tx(`settings:tools-page.mode-${value}`)} />;
}

export function ExposurePreference({ label, value, change, fallback, description }: {
  label: string; value?: Preference | null; change: (value?: Preference) => void; fallback: string; description?: string;
}) {
  const tx = useTranslation();
  return <Choice<Preference | ''> label={label} value={value ?? ''} description={description}
    options={[['', fallback], ['direct', tx('resources:source-policy.direct')], ['code_mode', tx('resources:source-policy.code_mode')]]}
    onChange={next => change(next || undefined)} />;
}

export function BuiltinFields({ value, change, child = false }: {
  value: Builtins; change: (next: Builtins) => void; child?: boolean;
}) {
  const latest = useRef({ value, change });
  useLayoutEffect(() => { latest.current = { value, change }; }, [value, change]);
  const update = useCallback((name: string, exposure?: Preference) => {
    const next = { ...latest.current.value };
    if (exposure) next[name] = exposure;
    else delete next[name];
    latest.current.change(next);
  }, []);
  return <div className="grid grid-cols-[repeat(auto-fit,minmax(min(100%,16rem),1fr))] gap-2">
    {builtins.map(name => <BuiltinRow key={name} name={name} exposure={value[name]} child={child} update={update} />)}
  </div>;
}

const BuiltinRow = memo(function BuiltinRow({ name, exposure, child, update }: {
  name: string; exposure: Builtins[string]; child: boolean; update: (name: string, exposure?: Preference) => void;
}) {
  const tx = useTranslation();
  const following = useContext(FollowingGlobalContext);
  const Control = child ? Checkbox : Switch;
  const enabled = exposure === 'direct' || exposure === 'code_mode';
  return <div className="flex flex-wrap items-center justify-between gap-2 px-3 py-2.5 border border-border rounded-lg bg-card">
    <code className="text-[13px] text-foreground">{name}</code>
    <div className="flex items-center gap-2">
      {enabled && <Choice<Preference> hideLabel label={tx('settings:tools-page.exposure', { name })} value={exposure}
        options={[['direct', tx('resources:source-policy.direct')], ['code_mode', tx('resources:source-policy.code_mode')]]}
        onChange={next => update(name, next)} />}
      <Control disabled={following} aria-label={name} checked={enabled} onCheckedChange={on => update(name, on ? 'direct' : undefined)} />
    </div>
  </div>;
});

export function DerivedFields({ value, change, child = false, inherited }: {
  value: Derived; change: (next: Derived) => void; child?: boolean; inherited?: Derived;
}) {
  const tx = useTranslation();
  return <div className="grid gap-3">
    {(['jobs', 'agents', 'mcp_resources'] as const).map(group => {
      if (child && group === 'agents') return null;
      const lower = inherited?.[group];
      return <ExposurePreference key={group} label={tx(`settings:tools-page.${group}`)} value={value[group]}
        description={tx(`settings:tools-page.${group}-help`)}
        fallback={lower ? tx('settings:tools-page.follow', { value: tx(`resources:source-policy.${lower}`) }) : tx('settings:copy.automatic')}
        change={exposure => {
          const next = { ...value };
          if (exposure) next[group] = exposure;
          else delete next[group];
          change(next);
        }} />;
    })}
  </div>;
}
