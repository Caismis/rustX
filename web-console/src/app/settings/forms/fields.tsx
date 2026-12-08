import { message, displayText, type DisplayText } from '../../../locale/translation';
import { SettingsNotice, useSettingsFeedback } from '../SettingsFeedback';
import { useTranslation, useNotice } from '../../../locale/react';
import { useContext, useId, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Textarea } from '@/components/ui/textarea';
import { JsonCodeEditor } from '../../../presentation/primitives/JsonCodeEditor';
import { Choice, Toggle } from '../primitives/aria';
import { UnitReset, type TypedUnitForm } from './bridge';
import { formatRequestParams, parseRequestParams, sameJson, type RequestParams } from './request-params';
import { settingsContentCss } from '../../../presentation/settings/settingsContentCss';

const fieldLabel = 'flex flex-col gap-1.5 min-w-0 text-[13px] font-medium text-foreground';
const fieldGroup = 'flex flex-col gap-2.5 border-0 m-0 p-0 min-w-0';
const fieldLegend = 'text-[13px] font-medium text-foreground mb-1';

/** The typed field layer over one unit's TanStack Form instance.
 *
 * These components own field mechanics only: reading and writing one typed
 * path of a nested authored document, the local touched/dirty metadata a form
 * needs to present itself, and syntactic validation.
 *
 * Validation here is deliberately narrow — a required identity, a parseable
 * URL, a positive number, a well-formed JSON object. Native Rust remains the
 * authority on configuration semantics, source validity, Provider/Model
 * legality, capability legality, policy legality and exact mutation
 * acceptance. There is no browser mirror of the native configuration schema,
 * and no native-valid configuration is refused here. */

interface BoundField { state: { value: unknown; meta: { errors: unknown[]; isTouched: boolean } }; handleChange: (value: never) => void; handleBlur: () => void; name: string }

/** A path into one authored document.
 *
 * TanStack's own `DeepKeys<T>` cannot be used for these documents: several of
 * them embed `RequestParams`, whose values are arbitrarily nested JSON, so
 * the deep key expansion never terminates. This checks the top-level field
 * name — the part a rename actually breaks — and leaves the nested suffix
 * free, which is exactly as much as the type system can say here. */
export type FieldPath<T> = Extract<keyof T, string> | `${Extract<keyof T, string>}.${string}`;

/** The one place the TanStack generic surface is erased. Every exported field
 * below stays typed against the unit's own authored document. */
function Bound<T, V>({ form, name, children }: {
  form: TypedUnitForm<T>; name: FieldPath<T>;
  children: (value: V, change: (value: V) => void, field: BoundField) => ReactNode;
}) {
  const Field = form.Field as unknown as (props: { name: string; children: (field: BoundField) => ReactNode }) => ReactNode;
  return <Field name={name as string}>{field => children(field.state.value as V, value => field.handleChange(value as never), field)}</Field>;
}

function Errors({ field, label }: { field: BoundField; label: string }) {
  const tx = useTranslation();
  const errors = field.state.meta.errors.filter(Boolean);
  if (!field.state.meta.isTouched || !errors.length) return null;
  const message = [...new Set(errors.map(error => displayText(tx, ((error as { message?: DisplayText })?.message ?? error) as DisplayText)))].join(' ');
  return <SettingsNotice text={message.startsWith(label) ? message : `${label} · ${message}`} fallback={<span role="alert" className={settingsContentCss.error}>{message}</span>}/>;
}

/** Syntactic checks a browser can make truthfully. Each returns a message or
 * `undefined`; none of them decides whether native would accept the value. */
export const syntactic = {
  required: (value: unknown) => (value === undefined || value === null || String(value).trim() === '') ? message('settings:validation.required') : undefined,
  url: (value: unknown) => { if (!value) return undefined; try { new URL(String(value)); return undefined; } catch { return message('settings:validation.url'); } },
  positive: (value: unknown) => value === undefined || value === null || value === '' ? undefined : Number.isFinite(Number(value)) && Number(value) > 0 ? undefined : message('settings:validation.positive'),
};

export function Text<T>({ form, name, label, required = false, url = false, placeholder, validate: additional }: {
  form: TypedUnitForm<T>; name: FieldPath<T>; label: string; required?: boolean; url?: boolean; placeholder?: string;
  validate?: (value: unknown) => DisplayText | undefined;
}) {
  const validate = ({ value }: { value: unknown }) => (required ? syntactic.required(value) : undefined) ?? (url ? syntactic.url(value) : undefined) ?? additional?.(value);
  const Field = form.Field as unknown as (props: { name: string; validators: { onChange: typeof validate }; children: (field: BoundField) => ReactNode }) => ReactNode;
  return <Field name={name as string} validators={{ onChange: validate }}>{field => <label className={fieldLabel}>{label}
    <Input aria-label={label} value={(field.state.value as string | null | undefined) ?? ''} placeholder={placeholder} required={required}
      aria-invalid={field.state.meta.errors.filter(Boolean).length > 0 || undefined}
      onBlur={field.handleBlur} onChange={event => field.handleChange(event.target.value as never)} />
    <Errors field={field} label={label}/>
  </label>}</Field>;
}

/** A secret-bearing authored field. The value is memory-only: it is never
 * persisted, never echoed into a URL, never logged and never read back from
 * native. Autofill is disabled so no browser store retains it either. */
export function Secret<T>({ form, name, label, required = false }: {
  form: TypedUnitForm<T>; name: FieldPath<T>; label: string; required?: boolean;
}) {
  return <Bound<T, string | null | undefined> form={form} name={name}>{(value, change, field) => <label className={fieldLabel}>{label}
    <Input type="password" autoComplete="new-password" spellCheck={false} value={value ?? ''}
      required={required} onBlur={field.handleBlur} onChange={event => change(event.target.value)} />
  </label>}</Bound>;
}

export function Area<T>({ form, name, label }: { form: TypedUnitForm<T>; name: FieldPath<T>; label: string }) {
  return <Bound<T, string | null | undefined> form={form} name={name}>{(value, change, field) => <label className={fieldLabel}>{label}
    <Textarea value={value ?? ''} onBlur={field.handleBlur} onChange={event => change(event.target.value)} />
  </label>}</Bound>;
}

export function Numeric<T>({ form, name, label, min = 1, empty = null, required = false, validate: additional, listenTo }: {
  form: TypedUnitForm<T>; name: FieldPath<T>; label: string; min?: number; empty?: null | undefined; required?: boolean;
  validate?: (value: unknown) => DisplayText | undefined;
  listenTo?: FieldPath<T>[];
}) {
  const validate = ({ value }: { value: unknown }) => (required ? syntactic.required(value) : undefined) ?? syntactic.positive(value) ?? additional?.(value);
  const Field = form.Field as unknown as (props: { name: string; validators: { onChange: typeof validate; onChangeListenTo?: string[] }; children: (field: BoundField) => ReactNode }) => ReactNode;
  return <Field name={name as string} validators={{ onChange: validate, onChangeListenTo: listenTo }}>{field => <label className={fieldLabel}>{label}
    <Input aria-label={label} type="number" min={min} required={required} value={(field.state.value as number | string | null | undefined) ?? ''}
      aria-invalid={field.state.meta.errors.filter(Boolean).length > 0 || undefined}
      onBlur={field.handleBlur} onChange={event => field.handleChange((event.target.value ? Number(event.target.value) : empty) as never)} />
    <Errors field={field} label={label}/>
  </label>}</Field>;
}

/** A numeric field native models as a decimal string, kept as a string so no
 * precision is lost in the browser. */
export function NumericText<T>({ form, name, label, required = false }: { form: TypedUnitForm<T>; name: FieldPath<T>; label: string; required?: boolean }) {
  const validate = ({ value }: { value: unknown }) => {
    if (required && syntactic.required(value)) return syntactic.required(value);
    if (value === undefined || value === null || value === '') return undefined;
    return /^[1-9][0-9]*$/.test(String(value)) && BigInt(String(value)) <= 18446744073709551615n
      ? undefined : message('settings:validation.positive-integer');
  };
  const Field = form.Field as unknown as (props: { name: string; validators: { onChange: typeof validate }; children: (field: BoundField) => ReactNode }) => ReactNode;
  return <Field name={name as string} validators={{ onChange: validate }}>{field => <label className={fieldLabel}>{label}
    <Input aria-label={label} type="number" min={1} required={required} value={(field.state.value as string | null | undefined) ?? ''}
      aria-invalid={field.state.meta.errors.filter(Boolean).length > 0 || undefined}
      onBlur={field.handleBlur} onChange={event => field.handleChange((event.target.value || null) as never)} />
    <Errors field={field} label={label}/>
  </label>}</Field>;
}

export function Enum<T, V extends string>({ form, name, label, options, empty }: {
  form: TypedUnitForm<T>; name: FieldPath<T>; label: string;
  options: readonly (readonly [V, string])[];
  /** The label of the absent selection. Present exactly when the native unit
   * distinguishes "no authored value" from every value it admits. */
  empty?: string;
}) {
  const choices = empty === undefined ? options : ([['', empty], ...options] as readonly (readonly [string, string])[]);
  return <Bound<T, V | null | undefined> form={form} name={name}>{(value, change) =>
    <Choice label={label} value={(value ?? '') as string} options={choices}
      onChange={next => change((next === '' ? null : next) as V)} />}</Bound>;
}

export function Bool<T>({ form, name, label }: { form: TypedUnitForm<T>; name: FieldPath<T>; label: string }) {
  return <Bound<T, boolean | null | undefined> form={form} name={name}>{(value, change) =>
    <Toggle label={label} checked={!!value} onChange={change} />}</Bound>;
}

/** A list of identities. An empty list is an authored empty list and is never
 * presented as an absent value. */
export function Strings<T>({ form, name, label }: { form: TypedUnitForm<T>; name: FieldPath<T>; label: string }) {
  const tx = useTranslation();
  const Field = form.Field as unknown as (props: { name: string; mode: 'array'; children: (field: BoundField & { pushValue: (value: never) => void; removeValue: (index: number) => void }) => ReactNode }) => ReactNode;
  return <Field name={name as string} mode="array">{field => {
    const value = (field.state.value as string[] | null | undefined) ?? [];
    return <fieldset className={fieldGroup}><legend className={fieldLegend}>{label}</legend>
      {value.map((entry, index) => <div className={settingsContentCss.names} key={index}>
        <Input aria-label={tx('settings:extension-detail.value-value', { p0: label, p1: index + 1 })} value={entry}
          onChange={event => field.handleChange(value.map((item, at) => at === index ? event.target.value : item) as never)} />
        <Button variant="outline" size="coss-sm" aria-label={tx('settings:controls.remove-value-value', { p0: label, p1: index + 1 })} onClick={() => field.removeValue(index)}>{tx('settings:controls.remove')}{' '}</Button>
      </div>)}
      <div>
        <Button variant="outline" size="coss-sm" onClick={() => field.pushValue('' as never)}>{tx('settings:extensions-page.add')}{' '}{label}</Button>
      </div>
      {!value.length && <p className={settingsContentCss.hintCls}>{tx('settings:controls.empty-list-no-entries')}</p>}
    </fieldset>;
  }}</Field>;
}

/** A `Record<string, string>` of named entries — MCP environment references,
 * headers and their literal counterparts.
 *
 * When `secret` is set the values are authored secrets: they are rendered as
 * password inputs, held in memory only, and never read back from native. */
export function Entries<T>({ form, name, label, secret = false }: {
  form: TypedUnitForm<T>; name: FieldPath<T>; label: string; secret?: boolean;
}) {
  return <Bound<T, Record<string, string> | null | undefined> form={form} name={name}>{(raw, change) =>
    <EntryRows label={label} value={raw ?? {}} change={change} secret={secret} />}</Bound>;
}
export function EntryRows({ label, value, change, secret = false }: {
  label: string; value: Record<string, string>; change: (value: Record<string, string>) => void; secret?: boolean;
}) {
  const tx = useTranslation();
  const [key, setKey] = useState('');
  const id = useId();
  const duplicate = key !== '' && key in value;
  return <fieldset className={fieldGroup}><legend className={fieldLegend}>{label}</legend>
    {Object.entries(value).map(([entry, current]) => <div key={entry} className="flex flex-wrap items-end gap-2">
      <div className="flex-1 min-w-[160px]">
        <label className={fieldLabel}>{entry}<Input type={secret ? 'password' : 'text'} autoComplete={secret ? 'new-password' : undefined} value={current}
          onChange={event => change({ ...value, [entry]: event.target.value })} /></label>
      </div>
      <Button variant="outline" size="coss-sm" onClick={() => { const next = { ...value }; delete next[entry]; change(next); }}>{tx('settings:controls.remove')}{' '}{entry}</Button>
    </div>)}
    <div className="flex flex-wrap items-end gap-2">
      <div className="flex flex-col gap-1.5 flex-1 min-w-[160px]">
        <label htmlFor={id} className="text-[13px] font-medium text-foreground">{label} {tx('settings:fields.name')}</label>
        <Input id={id} value={key} aria-invalid={duplicate || undefined} onChange={event => setKey(event.target.value)} />
      </div>
      <Button variant="outline" size="coss-sm" disabled={!key || duplicate} onClick={() => { change({ ...value, [key]: '' }); setKey(''); }}>{tx('settings:extensions-page.add')}{' '}{label}</Button>
    </div>
    <SettingsNotice text={duplicate ? `${key} ${tx('settings:fields.is-already-listed')}` : undefined}/>
  </fieldset>;
}

/** Provider-native request parameters bound to one form path. */
export function RequestParameters<T>({ form, name, label, optional = true }: {
  form: TypedUnitForm<T>; name: FieldPath<T>; label: string; optional?: boolean;
}) {
  return <Bound<T, RequestParams | null | undefined> form={form} name={name}>{(raw, change) =>
    <JsonObjectEditor label={label} value={raw ?? undefined} optional={optional} change={change} />}</Bound>;
}

/** One native configuration or request-parameter object, edited as whole JSON:
 * paste or type nested objects, arrays and `null` without losing their shape.
 *
 * The parsed object belongs to the unit's transaction actor, through the
 * form. The text is a transient buffer for exactly what the actor cannot
 * hold: text that is not one JSON object without repeated keys. Such text
 * stays visible with its diagnostic, the field's custom validity blocks the
 * form's submission, and nothing is emitted, so an invalid draft can never
 * become configuration. A whitespace or key-order edit of the same object is
 * not a change and begins no draft.
 *
 * The buffer follows its owner: when `value` becomes structurally different
 * from what this editor last reflected, the owner changed it — a discarded
 * draft, a reviewed revision, a commit — and the text, its diagnostic and the
 * custom validity are replaced by the owner's value. Following never emits.
 *
 * `optional` distinguishes an absent object (blank text) from an authored
 * `{}`. Native Rust remains the authority on protected keys, profile
 * ownership and every other semantic. */
export function JsonObjectEditor({ label, value, change, optional = true, hint }: {
  label: string; value: RequestParams | undefined; change: (value: RequestParams | undefined) => void; optional?: boolean;
  hint?: string;
}) {
  const tx = useTranslation();
  const display = (current: RequestParams | undefined) => current === undefined ? '' : formatRequestParams(current);
  const [text, setText] = useState(() => display(value));
  const [error, setError] = useNotice();
  const transient = useSettingsFeedback();
  const reflected = useRef(value);
  // Unparsed text is editor-local and never a draft, so the transaction owner
  // cannot reset it through the value alone: a discard or reviewed revision
  // may present the very value this editor already reflects. The owner's
  // reset generation resynchronizes it; any other render keeps the text.
  const resets = useContext(UnitReset);
  const seen = useRef(resets);
  useLayoutEffect(() => {
    const reset = seen.current !== resets;
    seen.current = resets;
    if (!reset && sameJson(value, reflected.current)) return;
    reflected.current = value;
    setText(display(value));
    setError('');
  }, [value, resets]);
  const accept = (next: RequestParams | undefined) => {
    setError('');
    if (sameJson(next, reflected.current)) return;
    reflected.current = next;
    change(next);
  };
  return <div className="flex flex-col gap-1.5 min-w-0">
    <SettingsNotice text={transient && error ? `${label} · ${error}` : undefined}/>
    <JsonCodeEditor label={label} value={text} error={error} hideErrorText={transient}
      placeholder={tx(optional ? 'settings:fields.request-params-placeholder-optional' : 'settings:fields.request-params-placeholder-required')}
      onChange={next => {
        setText(next);
        if (next.trim() === '') { accept(optional ? undefined : {}); return; }
        const parsed = parseRequestParams(next);
        if (parsed.ok) { accept(parsed.value); return; }
        const failure = parsed.error;
        setError(failure.kind === 'syntax' ? message('settings:fields.request-params-invalid-json')
          : failure.kind === 'not_object' ? message('settings:fields.request-params-not-object')
            : message(failure.kind === 'duplicate_key' ? 'settings:fields.request-params-duplicate-key' : 'settings:fields.request-params-inexact-number',
              { p0: failure.line, p1: failure.column }));
      }} />
    <p className={settingsContentCss.hintCls}>{hint ?? tx('settings:fields.request-params-hint')}</p>
  </div>;
}
