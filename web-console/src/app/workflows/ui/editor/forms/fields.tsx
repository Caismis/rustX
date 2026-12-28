import { positiveSeconds } from '../../../../../../../protocol/app-server/seconds';
import { useId, useState, type ReactNode } from 'react';
import clsx from 'clsx';
import { useTranslation } from '../../../../../locale/react';
import { encodeField, fieldText, setField, type FieldAddress } from '../../../document/fields';
import type { FieldCommand, FieldError } from '../../../machines/editor';
import { useFieldDraft } from './drafts';
import { readJson } from '../../../../../../shared/json-numbers';
import { IconQuestionOutline14 } from '../../../../../presentation/primitives/icons';
import { Tooltip } from '../../../../../presentation/primitives/Tooltip';
import { editorCss } from '../editorCss';
import { Input as TextInput } from '@/presentation/primitives/Input';
import { EnumSelect } from '@/presentation/primitives/EnumSelect';
import { Textarea } from '@/components/ui/textarea';

export function Field({ label, hint, children, error }: { label: string; hint?: ReactNode; children: (id: string, describedBy?: string) => ReactNode; error?: string }) {
  const id = useId(), hintId = `${id}-hint`;
  return <div className={editorCss.field}>
    <label htmlFor={id} className={editorCss.fieldLabel}>{label}</label>
    {children(id, hint || error ? hintId : undefined)}
    {(error || hint) && <small id={hintId} className={clsx(editorCss.hintCls, error && editorCss.hintError)} role={error ? 'alert' : undefined}>{error ?? hint}</small>}
  </div>;
}

/** A text control bound to one document field, named by its encoded
 * identity `field` (`encodeField`, or `workflowField` for the Workflow's
 * own fields). Every change is a semantic edit; one focus session of that
 * field coalesces into one undo step. */
export function TextField({ label, hint, value, field, onChange, multiline, mono, placeholder, list, invalid }: {
  label: string; hint?: ReactNode; value: string; field: string; onChange: (value: string, session: string) => void; multiline?: boolean; mono?: boolean; placeholder?: string; list?: string; invalid?: boolean;
}) {
  const [session, setSession] = useState(0);
  const key = field;
  return <Field label={label} hint={hint}>{(id, describedBy) => multiline
    ? <Textarea unstyled id={id} data-workflow-field={field} aria-describedby={describedBy} aria-invalid={invalid || undefined} className={clsx(editorCss.input, editorCss.textarea, mono && editorCss.mono)} value={value} placeholder={placeholder}
      onFocus={() => setSession(value => value + 1)} onChange={event => onChange(event.target.value, `${key}:${session}`)} />
    : <TextInput unstyled id={id} data-workflow-field={field} aria-describedby={describedBy} aria-invalid={invalid || undefined} className={clsx(editorCss.input, mono && editorCss.mono)} value={value} placeholder={placeholder} list={list} spellCheck={false}
      onFocus={() => setSession(value => value + 1)} onChange={event => onChange(event.target.value, `${key}:${session}`)} />}
  </Field>;
}

/** The author-facing explanation of a field error. */
export function useFieldError() {
  const tx = useTranslation();
  return (error: FieldError | undefined) => {
    switch (error?.kind) {
      case undefined: return undefined;
      case 'syntax': return tx('workflows:inspector.json-invalid');
      case 'number': return tx('workflows:inspector.json-number');
      case 'seconds': return tx('workflows:inspector.seconds-range', { p0: error.min, p1: error.max });
      case 'range': return tx('workflows:inspector.number-range', { p0: error.min, p1: error.max });
      case 'empty': return tx('workflows:inspector.field-empty');
      case 'changed': return tx('workflows:inspector.field-changed');
      case 'missing': return tx('workflows:inspector.field-missing');
      case 'occupied': return tx('workflows:inspector.field-occupied');
      case 'rejected': return tx(`workflows:rejection.${error.code}`);
    }
  };
}

/** Resolution of a draft whose field changed under it: keep the text over
 * the current value, or take the current value. */
export function ConflictActions({ field }: { field: { conflict?: 'changed' | 'missing'; keep: () => void; reset: () => void } }) {
  const tx = useTranslation();
  if (!field.conflict) return null;
  return <div className={editorCss.inline}>
    {field.conflict === 'changed' && <button type="button" className={editorCss.smallButton} onClick={field.keep}>{tx('workflows:inspector.field-keep')}</button>}
    <button type="button" className={editorCss.smallButton} onClick={field.reset}>{tx(field.conflict === 'changed' ? 'workflows:inspector.field-current' : 'workflows:inspector.field-discard')}</button>
  </div>;
}

/** Apply JSON text at a `value` address of the current document. */
export function jsonCommand(address: FieldAddress): FieldCommand {
  return (document, text) => {
    const reading = readJson(text);
    if (!reading.ok) return { status: 'rejected', error: { kind: reading.reason } };
    const current = fieldText(document, address);
    if (current === undefined) return { status: 'rejected', error: { kind: 'missing' } };
    if ((JSON.stringify(reading.value, null, 2) ?? 'null') === current) return { status: 'unchanged' };
    return { status: 'applied', document: setField(document, address, reading.value) };
  };
}

/** `line` edits a scalar (a number) on one line. */
export function JsonField({ label, hint, value, rows = 6, line, address }: { label: string; hint?: ReactNode; value: unknown; rows?: number; line?: boolean; address: FieldAddress }) {
  const describe = useFieldError();
  const field = useFieldDraft({ address, canonical: JSON.stringify(value, null, 2) ?? 'null', command: jsonCommand(address) });
  return <Field label={label} hint={hint} error={describe(field.error)}>{(id, describedBy) => <>
    {line ? <TextInput unstyled id={id} data-workflow-field={encodeField(address)} aria-describedby={describedBy} aria-invalid={!!field.error || undefined} className={clsx(editorCss.input, editorCss.mono)} value={field.text} spellCheck={false}
      onChange={event => field.change(event.target.value)} onBlur={field.apply} onKeyDown={event => { if (event.key === 'Enter' && !event.nativeEvent.isComposing) { event.preventDefault(); field.apply(); } }} />
    : <Textarea unstyled id={id} data-workflow-field={encodeField(address)} aria-describedby={describedBy} aria-invalid={!!field.error || undefined} className={clsx(editorCss.input, editorCss.textarea, editorCss.mono)} rows={rows} value={field.text} spellCheck={false}
      onChange={event => field.change(event.target.value)} onBlur={field.apply}
      onKeyDown={event => { if (event.key === 'Enter' && (event.metaKey || event.ctrlKey)) { event.preventDefault(); field.apply(); } }} />}
    <ConflictActions field={field} />
  </>}</Field>;
}

/** Plain metadata text uses the same versioned draft owner as JSON. Encoding
 * keeps its canonical field identity exact even for empty strings and quotes.
 * `compact` is an inline heading (as Dify's node title): clearing it removes
 * the authored text, so its owner falls back. `bare` is a borderless,
 * content-sized description under that heading. */
export function DraftTextField({ label, value, address, multiline, compact, bare, placeholder }: { label: string; value: string; address: FieldAddress; multiline?: boolean; compact?: boolean; bare?: boolean; placeholder?: string }) {
  const describe = useFieldError();
  const command = jsonCommand(address);
  const field = useFieldDraft({ address, canonical: JSON.stringify(value), command: compact
    ? (document, text) => { try { if (typeof JSON.parse(text) === 'string' && !JSON.parse(text).trim()) return fieldText(document, address) === undefined ? { status: 'unchanged' } : { status: 'applied', document: setField(document, address, undefined) }; } catch {  } return command(document, text); }
    : command });
  let text = field.text;
  try { const parsed: unknown = JSON.parse(field.text); if (typeof parsed === 'string') text = parsed; } catch {  }
  const control = (id?: string, describedBy?: string) => multiline
    ? <Textarea id={id} data-workflow-field={encodeField(address)} aria-label={compact ? label : undefined} aria-describedby={describedBy} unstyled className={bare ? editorCss.bareTextarea : clsx(editorCss.input, editorCss.textarea)} rows={bare ? 1 : undefined} placeholder={placeholder} value={text} aria-invalid={!!field.error || undefined} onChange={event => field.change(JSON.stringify(event.target.value))} onBlur={field.apply} />
    : <TextInput unstyled id={id} data-workflow-field={encodeField(address)} aria-label={compact ? label : undefined} aria-describedby={describedBy} className={compact ? editorCss.titleInput : editorCss.input} placeholder={placeholder} value={text} aria-invalid={!!field.error || undefined} onChange={event => field.change(JSON.stringify(event.target.value))} onBlur={field.apply} onKeyDown={event => { if (event.key === 'Enter' && !event.nativeEvent.isComposing) { event.currentTarget.blur(); field.apply(); } }} />;
  return compact ? <>{control()}{field.error && <small className={editorCss.hintError} role="alert">{describe(field.error)}</small>}<ConflictActions field={field} /></> : <Field label={label} error={describe(field.error)}>{(id, describedBy) => <>{control(id, describedBy)}<ConflictActions field={field} /></>}</Field>;
}

/** Incomplete or out-of-range numbers remain drafts across panel changes. */
export function NumberField({ label, value, address, min = 0, max = Number.MAX_SAFE_INTEGER, optional = false, hint }: { label: string; value?: number | null; address: FieldAddress; min?: number; max?: number; optional?: boolean; hint?: ReactNode }) {
  const describe = useFieldError(), location = optional ? { ...address, role: 'optional' as const } : address;
  const field = useFieldDraft({ address: location, canonical: value == null ? '' : String(value), command: (document, text) => {
    if (optional && text === '') return { status: 'applied', document: setField(document, location, undefined) };
    if (!text) return { status: 'rejected', error: { kind: 'empty' } };
    if (!/^\d+$/.test(text)) return { status: 'rejected', error: { kind: 'range', min, max } };
    const number = Number(text);
    if (!Number.isSafeInteger(number)) return { status: 'rejected', error: { kind: 'number' } };
    if (number < min || number > max) return { status: 'rejected', error: { kind: 'range', min, max } };
    return { status: 'applied', document: setField(document, location, number) };
  } });
  return <Field label={label} hint={hint} error={describe(field.error)}>{(id, describedBy) => <><TextInput unstyled id={id} data-workflow-field={encodeField(location)} className={editorCss.input} type="text" inputMode="numeric" value={field.text} aria-describedby={describedBy} aria-invalid={!!field.error || undefined}
    onChange={event => field.change(event.target.value)} onBlur={field.apply} onKeyDown={event => { if (event.key === 'Enter' && !event.nativeEvent.isComposing) field.apply(); }} /><ConflictActions field={field} /></>}</Field>;
}

const durations = ['600', '1800', '3600', '7200', '14400'] as const;

type WorkflowSecondsProps = { label: string; hint?: string; address: FieldAddress } & (
  | { retry: true; total?: never; value: number }
  | { retry?: false; total?: boolean; value?: string | null }
);

export function WorkflowSecondsField({ label, hint, value, address, retry, total }: WorkflowSecondsProps) {
  const tx = useTranslation();
  const [custom, setCustom] = useState(false);
  const describe = useFieldError();
  const min = retry ? 0.1 : 0.001;
  const max = retry ? 60 : 86400;
  const field = useFieldDraft({ address, canonical: value == null ? '' : String(value), command: (document, text) => {
    const seconds = positiveSeconds(text, BigInt(max) * 1000n);
    if ((seconds === undefined || Number(seconds) < min) && !(text === '' && address.role === 'optional')) {
      return { status: 'rejected', error: { kind: 'seconds', min, max } };
    }
    const next = retry ? Number(seconds) : seconds;
    if (next === value) return { status: 'unchanged' };
    return { status: 'applied', document: setField(document, address, next) };
  } });
  const preset = durations.find(seconds => Number(seconds) === Number(value ?? 3600));
  const exact = custom || !preset || field.pending;
  return <>
    {total && <SelectField label={tx('workflows:inspector.total')} value={exact ? 'custom' : preset}
      options={[...durations, 'custom' as const].map(seconds => ({ value: seconds, label: tx(`workflows:inspector.${seconds}`) }))}
      onChange={seconds => {
        setCustom(seconds === 'custom');
        if (seconds !== 'custom') {
          field.change(seconds === '3600' ? '' : seconds);
          field.apply();
        }
      }} />}
    {(!total || exact) && <Field label={label} hint={hint} error={describe(field.error)}>{(id, describedBy) => <>
      {retry && <input type="range" min={min} max={max} step="0.001" value={value} aria-label={label}
        onChange={event => { field.change(event.target.value); field.apply(); }} />}
      <TextInput unstyled id={id} data-workflow-field={encodeField(address)} className={editorCss.input}
        inputMode="decimal" value={field.text} aria-describedby={describedBy} aria-invalid={!!field.error || undefined}
        onChange={event => field.change(event.target.value)} onBlur={field.apply}
        onKeyDown={event => { if (event.key === 'Enter' && !event.nativeEvent.isComposing) field.apply(); }} />
      <ConflictActions field={field} />
    </>}</Field>}
  </>;
}

export function SelectField<T extends string>({ label, value, options, onChange, hint, disabled, field }: { field?: string; label: string; value: T; options: readonly { value: T; label: string }[]; onChange: (value: T) => void; hint?: ReactNode; disabled?: boolean }) {
  return <Field label={label} hint={hint}>{(id, describedBy) => <EnumSelect id={id} data-workflow-field={field} aria-describedby={describedBy} className={editorCss.input} disabled={disabled} label={label} value={value} options={options} onChange={onChange} />}</Field>;
}

/** A panel group. As Dify, `help` explains it in a "?" tooltip. */
export function Section({ title, help, aside, children }: { title: string; help?: string; aside?: ReactNode; children: ReactNode }) {
  return <section className={editorCss.group}>
    <h3 className={editorCss.groupHeading}>{help ? <span className={editorCss.headingText}>{title}<HelpTip text={help} /></span> : title}{aside !== undefined && <small>{aside}</small>}</h3>
    {children}
  </section>;
}

/** Dify's "?" beside a heading. */
export function HelpTip({ text }: { text: string }) {
  return <Tooltip label={text} side="bottom" maxWidth={240}><span className={editorCss.promptHint} tabIndex={0} aria-label={text}><IconQuestionOutline14 /></span></Tooltip>;
}
