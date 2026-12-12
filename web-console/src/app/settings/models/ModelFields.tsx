import { SettingsNotice } from '../SettingsFeedback';
/* Copyright (c) 2026 DeepSeek. MIT. Adapted typed request controls; see PROVENANCE.md. */
import { useContext, useId, useLayoutEffect, useRef, useState, type RefObject } from 'react';
import { ArrowDownIcon, ArrowUpIcon, PlusIcon, XIcon } from 'lucide-react';
import type { Model, Modality } from '../../../../../protocol/app-server/v89';
import { useTranslation } from '../../../locale/react';
import { message } from '../../../locale/translation';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Checkbox } from '@/components/ui/checkbox';
import { UnitReset, type TypedUnitForm as TypedForm } from '../forms/bridge';
import { Bool, JsonObjectEditor, Numeric, NumericText, RequestParameters, Text } from '../forms/fields';
import { Advanced, Choice } from '../primitives/aria';
import { settingsContentCss } from '../../../presentation/settings/settingsContentCss';
import { modelsCss } from './modelsCss';

const inputModalities: readonly Modality[] = ['text', 'image'];
export function ModelFields({ form, duplicate }: { form: TypedForm<Model>; duplicate?: (provider: string, id: string) => boolean }) {
  const tx = useTranslation();
  const resets = useContext(UnitReset);
  const modelParameters = useRef<HTMLDivElement>(null);
  return <>
    <div className={modelsCss.basicFields}>
      <Text form={form} name="id" label={tx('settings:models-page.wire-model-identity')} required
        validate={value => duplicate?.(form.state.values.provider, String(value).trim()) ? message('settings:models.duplicate') : undefined} />
      <NumericText form={form} name="context_window" label={tx('settings:models-page.context-window')} required />
      <Numeric form={form} name="max_output_tokens" label={tx('settings:models-page.maximum-output-tokens')} required listenTo={['context_window']}
        validate={value => !Number.isInteger(Number(value)) || Number(value) > 4294967295 ? message('settings:validation.positive-integer')
          : Number(value) >= Number(form.state.values.context_window) ? message('settings:models.output-context-limit') : undefined} />
    </div>
    <Advanced title={tx('settings:models.advanced')}>
    <InputModalities form={form} />
    <Bool form={form} name="capabilities.json_schema_output" label={tx('settings:models-page.json-schema-output')} />
    <Profiles key={resets} form={form} modelParameters={modelParameters} />
    <div ref={modelParameters}><ModelRequestParameters form={form} /></div>
    </Advanced>
  </>;
}

function InputModalities({ form }: { form: TypedForm<Model> }) {
  const tx = useTranslation();
  const Bound = form.Field as unknown as Field;
  return <Bound name="capabilities.input_modalities">{field => {
    const value = (field.state.value as Modality[] | undefined) ?? [];
    return <div className={modelsCss.modalityGroup}><span>{tx('settings:models-page.input-modalities')}</span><div className={modelsCss.chips}>{inputModalities.map(modality => <label className={modelsCss.chip} key={modality}>
      <Checkbox checked={value.includes(modality)} disabled={modality === 'text'}
        onCheckedChange={checked => field.handleChange((checked ? [...value, modality] : value.filter(item => item !== modality)) as never)} />{tx(`settings:model-option.${modality}`)}
    </label>)}</div></div>;
  }}</Bound>;
}

type Field = (props: { name: string; children: (field: { state: { value: unknown }; handleChange: (value: never) => void }) => React.ReactNode }) => React.ReactNode;
type ProfileMap = NonNullable<Model['profiles']>;

/** A Model's native request parameters, which exist only while the Model
 * declares no profiles: each profile then authors its own complete object. */
function ModelRequestParameters({ form }: { form: TypedForm<Model> }) {
  const tx = useTranslation();
  const Subscribe = form.Subscribe as unknown as (props: { selector: (state: { values: Model }) => boolean; children: (profiled: boolean) => React.ReactNode }) => React.ReactNode;
  return <Subscribe selector={state => Object.keys(state.values.profiles ?? {}).length > 0}>{profiled => profiled
    ? null
    : <RequestParameters form={form} name="request_params" label={tx('settings:models-page.model-request-parameters')} />}</Subscribe>;
}

/** General Model Profiles: named, complete and independent invocation
 * presets. A profile's name carries no meaning; its output default and native
 * parameters are exactly what it declares. Native Rust validates the declared
 * default, budgets within the hard maximum, and protected keys. */
function Profiles({ form, modelParameters }: { form: TypedForm<Model>; modelParameters: RefObject<HTMLDivElement | null> }) {
  const tx = useTranslation();
  const [adding, setAdding] = useState(false);
  const [identity, setIdentity] = useState('');
  const [selected, setSelected] = useState<string>();
  const [appended, setAppended] = useState<string>();
  // Enter/Escape can focus the plus button before React removes the input;
  // its resulting blur must not commit the same entry again or undo cancel.
  const addingDraft = useRef(false);
  const panel = useRef<HTMLDivElement>(null);
  const chips = useRef<HTMLDivElement>(null);
  const Bound = form.Field as unknown as Field;
  return <Bound name="request_params">{params => <Bound name="default_profile">{fallback => <Bound name="reasoning_profile_order">{ranking => <Bound name="profiles">{field => {
    const profiles = (field.state.value as ProfileMap | null | undefined) ?? {};
    const identities = Object.keys(profiles);
    const order = ranking.state.value as string[] | null | undefined;
    const current = selected && Object.hasOwn(profiles, selected) ? selected : identities[0];
    const name = identity.trim();
    const duplicate = Object.hasOwn(profiles, name);
    const setProfiles = (next: ProfileMap) => field.handleChange((Object.keys(next).length ? next : undefined) as never);
    const update = (id: string, profile: ProfileMap[string]) => setProfiles({ ...profiles, [id]: profile });
    const focusAdd = () => chips.current?.querySelector<HTMLButtonElement>('[data-add-profile]')?.focus();
    // A JSON syntax error lives in the editor, not in the native form value.
    // Validate before replacing its panel so switching cannot discard that text
    // and silently save the last valid parameters instead.
    const canSwitch = () => {
      const container = identities.length ? panel.current : modelParameters.current;
      const invalid = container?.querySelector<HTMLInputElement>('input:invalid');
      return invalid ? invalid.reportValidity() : true;
    };
    const finishAdd = () => {
      if (!addingDraft.current) return;
      if (!name) { addingDraft.current = false; setAdding(false); return; }
      if (duplicate || !canSwitch()) return;
      addingDraft.current = false;
      // The first profile starts from the Model's own parameters, which a
      // Model with profiles no longer declares.
      const seed = identities.length ? {} : (params.state.value as ProfileMap[string]['request_params'] | null | undefined) ?? {};
      if (!identities.length) { params.handleChange(undefined as never); fallback.handleChange(name as never); }
      update(name, { request_params: seed });
      if (order) { ranking.handleChange([...order, name] as never); setAppended(name); }
      setSelected(name);
      setIdentity('');
      setAdding(false);
      focusAdd();
    };
    return <fieldset className={modelsCss.profiles}><legend className={modelsCss.profilesLegend}>{tx('settings:models-page.model-profiles')}</legend>
      <div className={modelsCss.profileChips} ref={chips}>
        {identities.map(id => <div className={modelsCss.profileChip} key={id} data-selected={id === current}>
          <Button size="coss-sm" variant="ghost" className={modelsCss.profileChipSelect} aria-label={tx('settings:models-page.profile-value', { p0: id })} aria-pressed={id === current}
            onClick={() => { if (id !== current && canSwitch()) setSelected(id); }}>{id}</Button>
          <Button size="icon-xs" variant="ghost" className={modelsCss.profileChipDelete} aria-label={`${tx('settings:models-page.delete-profile')} ${id}`} onClick={() => {
            const next = { ...profiles }; delete next[id];
            const remaining = Object.keys(next);
            if (fallback.state.value === id) fallback.handleChange((remaining[0] ?? undefined) as never);
            if (id === current) setSelected(remaining[0]);
            setProfiles(next);
            if (order) ranking.handleChange((remaining.length ? order.filter(value => value !== id) : undefined) as never);
            if (appended === id) setAppended(undefined);
            focusAdd();
          }}><XIcon className="size-3.5" aria-hidden="true" /></Button>
        </div>)}
        {adding && <Input size="sm" autoFocus aria-label={tx('settings:models-page.new-profile-identity')} className={modelsCss.profileName}
          value={identity} aria-invalid={duplicate || undefined}
          onChange={event => setIdentity(event.target.value)} onBlur={finishAdd} onKeyDown={event => {
            if (event.key === 'Enter') { event.preventDefault(); finishAdd(); }
            if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); addingDraft.current = false; setAdding(false); setIdentity(''); focusAdd(); }
          }} />}
        <Button data-add-profile size="icon-sm" variant="outline" aria-label={tx('settings:models-page.add-profile')}
          onClick={() => { if (canSwitch()) { addingDraft.current = true; setIdentity(''); setAdding(true); } }}><PlusIcon className="size-3.5" aria-hidden="true" /></Button>
      </div>
      <SettingsNotice text={adding && duplicate ? `${name} ${tx('settings:fields.is-already-listed')}` : undefined}/>
      <div ref={panel}>
        {current && <ProfileFields key={current} id={current} profile={profiles[current]} change={next => update(current, next)} />}
      </div>
      {identities.length > 0 && <Choice label={tx('settings:models-page.default-profile')} value={(fallback.state.value as string | null | undefined) ?? ''}
        options={[['', tx('settings:copy.unspecified')], ...identities.map(id => [id, id] as const)]}
        onChange={id => fallback.handleChange((id || undefined) as never)} />}
      <ReasoningOrder identities={identities} order={order ?? undefined} appended={appended}
        change={next => { ranking.handleChange(next as never); setAppended(undefined); }} />
      {!identities.length && <p className={settingsContentCss.hintCls}>{tx('settings:models-page.no-profiles')}</p>}
    </fieldset>;
  }}</Bound>}</Bound>}</Bound>}</Bound>;
}

/** Only this dedicated editor uses semantic order. Profile panels and the
 * default selector keep their existing identity enumeration and local buffers. */
function ReasoningOrder({ identities, order, appended, change }: {
  identities: string[]; order?: string[]; appended?: string; change: (next: string[] | undefined) => void;
}) {
  const tx = useTranslation();
  const label = useId();
  const list = useRef<HTMLOListElement>(null);
  const focus = useRef<{ id: string; direction: string } | null>(null);
  useLayoutEffect(() => {
    const target = focus.current;
    if (!target) return;
    const row = [...(list.current?.children ?? [])].find(row => row.getAttribute('data-profile-order') === target.id);
    row?.querySelector<HTMLButtonElement>(`[data-move="${target.direction}"]`)?.focus();
    focus.current = null;
  }, [order]);
  const move = (from: number, to: number, direction: string) => {
    if (!order || to < 0 || to >= order.length) return;
    const next = [...order];
    [next[from], next[to]] = [next[to], next[from]];
    focus.current = { id: order[from], direction };
    change(next);
  };
  return <section className={modelsCss.reasoningOrder} aria-labelledby={label}>
    <div className={modelsCss.reasoningHeading}><span id={label}>{tx('settings:models-page.reasoning-order')}</span>
      {identities.length > 0 && (order
        ? <Button size="coss-sm" variant="ghost" onClick={() => change(undefined)}>{tx('settings:models-page.clear-reasoning-order')}</Button>
        : <Button size="coss-sm" variant="outline" onClick={() => change([...identities].sort())}>{tx('settings:models-page.configure-reasoning-order')}</Button>)}
    </div>
    {!identities.length ? <p className={settingsContentCss.hintCls}>{tx('settings:models-page.reasoning-requires-profiles')}</p>
      : !order ? <p className={settingsContentCss.hintCls}>{tx('settings:models-page.reasoning-not-configured')}</p>
      : <>
        <ol ref={list} className={modelsCss.reasoningList} aria-label={tx('settings:models-page.reasoning-order')}>
          {order.map((id, index) => <li key={id} data-profile-order={id} className={modelsCss.reasoningItem}>
            <div className={modelsCss.reasoningItemRow}>
              <span className={modelsCss.reasoningItemName}>{id}</span>
              <Button size="icon-xs" variant="ghost" data-move="up" aria-label={tx('settings:models-page.reasoning-move-up', { p0: id })}
                aria-disabled={index === 0} className="aria-disabled:opacity-40 aria-disabled:cursor-default" onClick={() => move(index, index - 1, 'up')}><ArrowUpIcon className="size-3.5" aria-hidden="true" /></Button>
              <Button size="icon-xs" variant="ghost" data-move="down" aria-label={tx('settings:models-page.reasoning-move-down', { p0: id })}
                aria-disabled={index === order.length - 1} className="aria-disabled:opacity-40 aria-disabled:cursor-default" onClick={() => move(index, index + 1, 'down')}><ArrowDownIcon className="size-3.5" aria-hidden="true" /></Button>
            </div>
          </li>)}
        </ol>
        <p className={settingsContentCss.hintCls}>{tx('settings:models-page.reasoning-draft-help')}</p>
        <SettingsNotice tone="success" text={appended ? tx('settings:models-page.reasoning-appended', { p0: appended }) : undefined}/>
      </>}
    <p className={settingsContentCss.hintCls}>{tx('settings:models-page.reasoning-help')}</p>
  </section>;
}

function ProfileFields({ id, profile, change }: { id: string; profile: ProfileMap[string]; change: (next: ProfileMap[string]) => void }) {
  const tx = useTranslation();
  return <div role="group" aria-label={tx('settings:models-page.profile-value', { p0: id })} data-profile={id} className="flex flex-col gap-3">
    <label className={modelsCss.fieldLabel}>{tx('settings:models-page.profile-output-limit')}
      <Input type="number" min="1" max="4294967295" step="1" value={profile.max_output_tokens ?? ''}
        placeholder={tx('settings:models-page.profile-output-default')}
        onChange={event => change({ ...profile, max_output_tokens: event.target.value ? Number(event.target.value) : undefined })}/>
    </label>
    <JsonObjectEditor label={tx('settings:models-page.profile-parameters')} value={profile.request_params ?? {}} optional={false}
      hint={tx('settings:models-page.profile-parameters-hint')}
      change={request_params => change({ ...profile, request_params: request_params ?? {} })} />
  </div>;
}
