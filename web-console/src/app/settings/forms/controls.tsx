import { useTranslation } from '../../../locale/react';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Checkbox } from '@/components/ui/checkbox';
import { Choice } from '../primitives/aria';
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

export function Names({ label, value, change }: { label: string; value: string[]; change: (value: string[]) => void }) {
  const tx = useTranslation();
  return <fieldset className={fieldGroup}><legend className={fieldLegend}>{label}</legend>
    {value.map((name, index) => <div className={settingsContentCss.names} key={index}>
      <Input aria-label={tx('settings:extension-detail.value-value', { p0: label, p1: index + 1 })} value={name}
        onChange={event => change(value.map((item, at) => at === index ? event.target.value : item))} />
      <Button variant="outline" size="coss-sm" aria-label={tx('settings:controls.remove-value-value', { p0: label, p1: index + 1 })} onClick={() => change(value.filter((_, at) => at !== index))}>{tx('settings:controls.remove')}</Button>
    </div>)}
    <div>
      <Button variant="outline" size="coss-sm" onClick={() => change([...value, ''])}>{tx('settings:extensions-page.add')}{' '}{label}</Button>
    </div>
    {!value.length && <p className={settingsContentCss.hintCls}>{tx('settings:controls.empty-list-no-entries')}</p>}
  </fieldset>;
}

/** The native `all` / exact-identities / explicit-none selection.
 *
 * The three are distinct native values and are never collapsed: `all` is not
 * "every identity currently known", an explicit empty list is an authored
 * decision to select none, and an absent unit is neither. */
export function Selection({ label, value, change }: { label: string; value: 'all' | string[]; change: (value: 'all' | string[]) => void }) {
  const tx = useTranslation();
  const mode = value === 'all' ? 'all' : value.length ? 'exact' : 'none';
  return <fieldset className={fieldGroup}><legend className={fieldLegend}>{label}</legend>
    <Choice label={tx('settings:controls.selection')} value={mode} options={[['none', tx('settings:copy.none')], ['all', tx('settings:copy.all')], ['exact', tx('settings:copy.exact-identities')]]}
      onChange={next => change(next === 'all' ? 'all' : next === 'exact' ? [''] : [])} />
    {Array.isArray(value) && value.length > 0 && <Names label={tx('settings:controls.value-identities', { p0: label })} value={value} change={change} />}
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

/** The native Tool identities a policy may be authored for, and the complete
 * set of built-in Tool identities an Agent may be granted. The five Agent
 * controls are deliberately absent: native composes them as one group from the
 * Agent allowlist, and rejects any individual selection of them. */
export const policyTools = ['read', 'write', 'edit', 'glob', 'grep', 'bash'] as const;
export const nativeTools = [...policyTools, 'read_image', 'ask_user', 'job_list', 'job_status', 'job_wait', 'job_cancel'];
