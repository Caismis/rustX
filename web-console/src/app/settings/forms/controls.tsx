import { useId, useState } from 'react';
import { positiveSeconds } from '../../../../../protocol/app-server/seconds';
import { useTranslation } from '../../../locale/react';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Checkbox } from '@/components/ui/checkbox';
import { settingsContentCss } from '../../../presentation/settings/settingsContentCss';

const fieldLabel = 'flex flex-col gap-1.5 min-w-0 text-[13px] font-medium text-foreground';
const fieldGroup = 'flex flex-col gap-2.5 border-0 m-0 p-0 min-w-0';
const fieldLegend = 'text-[13px] font-medium text-foreground mb-1';

/** Plain value-contract controls, for semantic units that are one scalar or
 * one small closed choice. A typed form layer would add field mechanics to
 * these without removing any, so they stay ordinary controlled inputs. */

export function TextField({ label, value, change, required = false, secret = false }: {
  label: string; value?: string | null; change: (value: string) => void; required?: boolean; secret?: boolean;
}) {
  return <label className={fieldLabel}>{label}<Input type={secret ? 'password' : 'text'} value={value ?? ''} required={required}
    onChange={event => change(event.target.value)} autoComplete={secret ? 'new-password' : undefined} /></label>;
}

export function SecondsField({ label, value, change, required = false, profile = false }: {
  label: string; value?: string | null; change: (value: string) => void; required?: boolean; profile?: boolean;
}) {
  const tx = useTranslation(), errorId = useId();
  const [editing, setEditing] = useState<{ text: string; value: string }>();
  const current = value ?? '';
  const shown = editing?.value === current ? editing.text : current;
  const max = profile ? 86_400_000n : undefined;
  const seconds = positiveSeconds(current, max);
  const invalid = current === '' ? required : !seconds || (seconds.includes('.') && String(Number(seconds)) !== seconds);
  const error = invalid ? tx(profile ? 'settings:advanced.profile-seconds-invalid' : 'settings:advanced.seconds-invalid') : '';
  return <div className="min-w-0">
    <label className={fieldLabel}>{label}
      <Input inputMode="decimal" value={shown} required={required}
        ref={input => { input?.setCustomValidity(error); }} aria-invalid={invalid || undefined} aria-describedby={invalid ? errorId : undefined}
        onChange={event => {
          const text = event.target.value;
          const next = positiveSeconds(text, max) ?? text;
          setEditing({ text, value: next });
          change(next);
        }} onBlur={() => setEditing(undefined)} />
    </label>
    {invalid && <small className={settingsContentCss.error} id={errorId}>{error}</small>}
  </div>;
}

export function Names({ label, value, change }: { label: string; value: string[]; change: (value: string[]) => void }) {
  const tx = useTranslation();
  return <fieldset className={fieldGroup}><legend className={fieldLegend}>{label}</legend>
    {value.map((name, index) => <div className={settingsContentCss.names} key={index}>
      <Input aria-label={tx('settings:extension-detail.value-value', { p0: label, p1: index + 1 })} value={name}
        onChange={event => change(value.map((item, at) => at === index ? event.target.value : item))} />
      <Button variant="outline" size="sm" aria-label={tx('settings:controls.remove-value-value', { p0: label, p1: index + 1 })} onClick={() => change(value.filter((_, at) => at !== index))}>{tx('settings:controls.remove')}</Button>
    </div>)}
    <div>
      <Button variant="outline" size="sm" onClick={() => change([...value, ''])}>{tx('settings:extensions-page.add')}{' '}{label}</Button>
    </div>
    {!value.length && <p className={settingsContentCss.hintCls}>{tx('settings:controls.empty-list-no-entries')}</p>}
  </fieldset>;
}

export function CheckboxList({ label, values, selected, change }: {
  label: string; values: readonly string[]; selected: string[]; change: (next: string[]) => void;
}) {
  return <fieldset className={fieldGroup}><legend className={fieldLegend}>{label}</legend>
    <div className="flex flex-wrap gap-2">
      {[...new Set([...values, ...selected])].map(name => <label key={name} className="inline-flex items-center gap-2 px-2.5 py-1.5 rounded-lg border border-border bg-card text-[13px] text-foreground cursor-pointer transition-colors hover:bg-accent/60">
        <Checkbox checked={selected.includes(name)}
          onCheckedChange={checked => change(checked ? [...selected, name] : selected.filter(id => id !== name))} />{name}
      </label>)}
    </div>
  </fieldset>;
}
