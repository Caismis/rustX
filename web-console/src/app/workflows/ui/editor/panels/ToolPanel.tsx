import { fixedBash, selectedInputs, bashSeconds } from '../../../document/tool-inputs';
import clsx from 'clsx';
import { useId, useState } from 'react';
import type { WorkflowToolChoice } from '../../../../../../../protocol/app-server/v106';
import { useTranslation } from '../../../../../locale/react';
import { IconChevronDownOutline14 } from '../../../../../presentation/primitives/icons';
import { Switch } from '../../../../../presentation/primitives/Switch';
import { encodeField, fieldValue, setField, type FieldAddress } from '../../../document/fields';
import { useFieldDraft } from '../forms/drafts';
import { readJson } from '../../../../../../shared/json-numbers';
import { blockAt, nodeAt, type Value } from '../../../document/model';
import { schemaObject } from '../../../document/schema';
import { ReferencePicker } from '../forms/ReferencePicker';
import { JsonCodeEditor } from '../../../../../presentation/primitives/JsonCodeEditor';
import { TemplateInput, templateParts, templateValue } from '../forms/TemplateInput';
import { ValueEditor } from '../forms/ValueEditor';
import { ConflictActions, JsonField, Section, SelectField, TextField, useFieldError } from '../forms/fields';
import { CommandRejected, replaceNodeExits } from '../../../document/commands';
import { ErrorStrategy, RetrySettings, type Retry } from './InferencePanels';
import { useNode, type PanelProps } from './shared';
import { useToolCatalog } from '../toolCatalog';
import { IconPencil } from '../../icons';
import { editorCss } from '../editorCss';
import { Input as TextInput } from '@/presentation/primitives/Input';
import { EnumSelect } from '../../../../../presentation/primitives/EnumSelect';

type ToolNode = ReturnType<typeof useNode<'tool'>>;
type ArgumentKind = 'string' | 'enum' | 'integer' | 'number' | 'boolean' | 'json';

/** Arguments as one field per parameter: constructed fields, or the fields
 * of a literal object. Any other value is edited as a whole. */
function argumentFields(value: Value): Record<string, Value> | undefined {
  if (value.type === 'object') return value.fields;
  if (value.type === 'literal' && value.value && typeof value.value === 'object' && !Array.isArray(value.value))
    return Object.fromEntries(Object.entries(value.value).map(([key, item]) => [key, { type: 'literal', value: item }]));
  return undefined;
}

function argumentKind(schema: Record<string, unknown>): ArgumentKind {
  // TextInput accepts inline strings or a structured artifact reference.
  if (Array.isArray(schema.anyOf) && schema.anyOf.some(item => schemaObject(item)?.type === 'string')) return 'string';
  const types = (Array.isArray(schema.type) ? schema.type : [schema.type]).filter(type => type !== 'null');
  if (types.length !== 1) return 'json';
  if (types[0] === 'string') return Array.isArray(schema.enum) && schema.enum.every(item => typeof item === 'string') ? 'enum' : 'string';
  return types[0] === 'integer' || types[0] === 'number' || types[0] === 'boolean' ? types[0] : 'json';
}

/** As Dify's tool node: the selected Tool's parameters as an input form,
 * then its output variables. A source Tool is described by the scope's
 * catalog; a Tool nothing describes is configured by name with a raw value. */
export function ToolPanel(props: PanelProps) {
  const tx = useTranslation(), tool = useNode(props, 'tool'), { node } = tool, catalog = useToolCatalog();
  const { selector } = node, source = selector.origin === 'source' ? selector.source_id : undefined;
  const listing = catalog.sources.find(entry => entry.source.source_id === source);
  const choice = source === undefined ? props.vocabulary?.builtin_tools.find(item => item.name === selector.name)
    : listing?.source.tools.find(item => item.name === selector.name);
  const fields = argumentFields(node.arguments);
  return <>
    {fixedBash(selector) && <p className={editorCss.noteCls}>{tx('workflows:data.code-cwd')}</p>}
    {source !== undefined && listing?.loading && <p className={editorCss.noteCls} role="status">{tx('workflows:tool.loading')}</p>}
    <ToolSelection {...props} tool={tool} />
    {choice && fields ? <ToolInputs {...props} tool={tool} choice={choice} fields={fields} />
      : <Section title={tx('workflows:tool.inputs')}><ValueEditor label={tx('workflows:inspector.tool-arguments')} address={tool.at('arguments')} value={node.arguments} edit={props.edit} /></Section>}
    <ToolOutputs {...props} tool={tool} />
    <ToolFailure {...props} tool={tool} />
  </>;
}

function ToolFailure(props: PanelProps & { tool: ToolNode }) {
  const tx = useTranslation(), { node, at, update } = props.tool, strategy = node.on_error ?? { type: 'stop' as const };
  const setRetry = (next?: Retry) => update(current => {
    const { retry: _previous, ...rest } = current;
    return next ? { ...rest, retry: next } : rest;
  }, at('retry'));
  const choose = (type: typeof strategy.type) => {
    if (type === strategy.type) return;
    props.edit(document => {
      const owner = blockAt(document, props.block), current = owner && nodeAt(owner, props.id);
      if (current?.type !== 'tool') throw new CommandRejected('missing_node');
      const { on_error: _previous, ...rest } = current;
      const next = type === 'stop' ? undefined : type === 'fail_branch' ? { type } : { type, value: current.result.type === 'text' ? '' : {} };
      return replaceNodeExits(document, props.block, props.id, next ? { ...rest, on_error: next } : rest);
    });
  };
  return <>
    <RetrySettings interval={at('retry', 'interval_seconds')} retry={node.retry} setRetry={setRetry} />
    <ErrorStrategy strategy={strategy.type} choose={choose} note={tx('workflows:failure.tool-retry')}>
      {strategy.type === 'default_value' && <div className={editorCss.failureDefaults}>
        <JsonField label={tx('workflows:failure.default-value')} value={strategy.value} rows={4} address={at('on_error', 'value')} />
      </div>}
    </ErrorStrategy>
  </>;
}

function ToolSelection(props: PanelProps & { tool: ToolNode }) {
  const tx = useTranslation(), { node, at, update } = props.tool, catalog = useToolCatalog();
  const selectBuiltin = (name: string) => update(current => {
    const selector = { origin: 'builtin' as const, name };
    return { ...current, selector, arguments: selectedInputs(selector, current.arguments) };
  }, at('selector'));
  const sources = catalog.sources.map(entry => entry.source);
  const selectedSource = node.selector.origin === 'source' ? node.selector.source_id : '';
  const selected = catalog.sources.find(entry => entry.source.source_id === selectedSource);
  const tools = selected?.source.tools ?? [];
  const choices = (value: string, names: string[]) => [
    { value: '', label: tx('workflows:tool.choose') },
    ...(value && !names.includes(value) ? [{ value, label: value }] : []),
    ...names.map(name => ({ value: name, label: name })),
  ];
  return <Section title={tx('workflows:panel.tool-config')}>
    <SelectField label={tx('workflows:inspector.tool-origin')} value={node.selector.origin} options={[{ value: 'builtin', label: tx('workflows:inspector.tool-origin-builtin') }, { value: 'source', label: tx('workflows:inspector.tool-origin-source') }]}
      onChange={origin => { if (origin === node.selector.origin) return;
        if (origin === 'builtin') selectBuiltin(node.selector.name);
        else update(current => ({ ...current, selector: { origin, source_id: '', name: current.selector.name } }), at('selector')); }} />
    {node.selector.origin === 'source' && (sources.length
      ? <SelectField label={tx('workflows:inspector.tool-source')} value={node.selector.source_id}
        field={encodeField(at('selector', 'source_id'))} options={choices(selectedSource, sources.map(item => item.source_id))}
        onChange={source_id => {
          update(current => ({ ...current, selector: { origin: 'source', source_id, name: current.selector.name } }), at('selector', 'source_id'));
          catalog.loadSource(source_id);
        }} />
      : <TextField label={tx('workflows:inspector.tool-source')} value={node.selector.source_id} invalid={!node.selector.source_id} field={encodeField(at('selector', 'source_id'))}
        onChange={(source_id, session) => update(current => ({ ...current, selector: { origin: 'source', source_id, name: current.selector.name } }), at('selector', 'source_id'), undefined, session)} />)}
    {node.selector.origin === 'source' &&
      <button type="button" className={editorCss.chooserRetry} disabled={catalog.status === 'loading' || selected?.loading}
        onClick={() => void catalog.loadSource(selectedSource, catalog.status === 'ready' && selected?.source.state !== 'pending')}>
        {tx(selected?.source.state === 'listed' ? 'resources:refresh' : 'resources:plugins.load-tools')}
      </button>}
    {node.selector.origin === 'builtin'
      ? <SelectField label={tx('workflows:inspector.tool-name')} value={node.selector.name} field={encodeField(at('selector', 'name'))} options={choices(node.selector.name, (props.vocabulary?.builtin_tools ?? []).map(item => item.name))}
        onChange={selectBuiltin} />
      : tools.length
        ? <SelectField label={tx('workflows:inspector.tool-name')} value={node.selector.name}
          field={encodeField(at('selector', 'name'))} options={choices(node.selector.name, tools.map(item => item.name))}
          onChange={name => update(current => ({ ...current, selector: { ...current.selector, name } }), at('selector', 'name'))} />
        : <TextField label={tx('workflows:inspector.tool-name')} value={node.selector.name} invalid={!node.selector.name} field={encodeField(at('selector', 'name'))}
          onChange={(name, session) => update(current => ({ ...current, selector: { ...current.selector, name } }), at('selector', 'name'), undefined, session)} />}
  </Section>;
}

function ToolInputs(props: PanelProps & { tool: ToolNode; choice: WorkflowToolChoice; fields: Record<string, Value> }) {
  const tx = useTranslation(), { at, update } = props.tool;
  const schema = schemaObject(props.choice.input_schema), properties = schemaObject(schema?.properties) ?? {};
  const required = Array.isArray(schema?.required) ? schema.required : [];
  const set = (name: string, value: Value | undefined, session?: string) => update(current => {
    if (fixedBash(current.selector) && current.arguments.type === 'literal' && (!value || value.type === 'literal')) {
      const literal = { ...schemaObject(current.arguments.value) };
      if (value) literal[name] = value.value; else delete literal[name];
      return { ...current, arguments: { type: 'literal', value: literal } };
    }
    const fields = { ...argumentFields(current.arguments) };
    if (value) fields[name] = value; else delete fields[name];
    return { ...current, arguments: { type: 'object', fields } };
  }, at('arguments', 'fields', { key: name }), undefined, session);
  return <section className={editorCss.group} aria-label={tx('workflows:tool.inputs')}>
    <h3 className={editorCss.groupHeading}>{tx('workflows:tool.inputs')}</h3>
    <div className={editorCss.toolForm}>
      {Object.entries(properties).map(([name, value]) => <ToolArgument key={name} {...props} name={name} schema={schemaObject(value) ?? {}} required={required.includes(name)} value={props.fields[name]} set={set} />)}
      {!Object.keys(properties).length && <p className={editorCss.noteCls}>{tx('workflows:tool.no-inputs')}</p>}
    </div>
  </section>;
}

function ToolArgument({ name, schema, required, value, set, tool, edit }: PanelProps & {
  tool: ToolNode; name: string; schema: Record<string, unknown>; required: boolean; value?: Value; set: (name: string, value: Value | undefined, session?: string) => void;
}) {
  const tx = useTranslation(), address = tool.at('arguments', 'fields', { key: name }), kind = value?.type === 'literal' && typeof value.value === 'object' ? 'json' : argumentKind(schema);
  const deadline = fixedBash(tool.node.selector) && name === 'timeout_seconds';
  const description = deadline ? tx('workflows:tool.bash-timeout') : typeof schema.description === 'string' ? schema.description : undefined;
  const constant = value?.type === 'literal' ? value.value : undefined;
  const variable = value?.type === 'reference';
  const options = kind === 'enum' ? schema.enum as string[] : [];
  const selected = typeof constant === 'string' ? options.indexOf(constant) : -1;
  return <div className={editorCss.toolArgument}>
    <div className={editorCss.toolArgumentHead}><b>{name}</b>{required && <span className={editorCss.required} aria-label={tx('workflows:tool.required')}>*</span>}</div>
    {description && <p className={editorCss.toolArgumentAbout}>{description}</p>}
    {value && value.type !== 'literal' && value.type !== 'reference' && !(kind === 'string' && value.type === 'template')
      ? <ValueEditor label={name} address={address} value={value} edit={edit} />
      : kind === 'string' ? <TemplateInput parts={templateParts(value)} address={address} edit={edit} label={name} badge={tx('workflows:tool.type-string')} invalid={required && !value}
      multiline={name === 'content' || name === 'command' && fixedBash(tool.node.selector)}
      onChange={(parts, session) => set(name, templateValue(parts), `${encodeField(address)}:${session}`)} />
      // As Dify's FormInputItem: a JSON constant's editor sits under the switch.
      : <div className={kind === 'json' && !variable ? editorCss.toolArgumentStack : editorCss.toolArgumentRow}>
        {/* As Dify's FormInputTypeSwitch: a variable, or a constant. */}
        <div className={editorCss.typeSwitch} role="radiogroup" aria-label={tx('workflows:value.kind')}>
          <button type="button" role="radio" aria-checked={variable} title={tx('workflows:tool.variable')} aria-label={tx('workflows:tool.variable')} className={clsx(variable && editorCss.typeSwitchActive)}
            onClick={() => { if (!variable) set(name, { type: 'reference', path: [] }); }}>{/* i18n-raw: Dify's variable glyph */ '{x}'}</button>
          <button type="button" role="radio" aria-checked={!variable} title={tx('workflows:tool.constant')} aria-label={tx('workflows:tool.constant')} className={clsx(!variable && editorCss.typeSwitchActive)}
            onClick={() => { if (variable) set(name, undefined); }}><IconPencil size={14} /></button>
        </div>
        {variable ? <ReferencePicker address={address} path={value.path} edit={edit} placeholder={tx('workflows:branch.select-variable')} onChoose={choice => set(name, { type: 'reference', path: choice.path })} />
          : kind === 'boolean' ? <span className={editorCss.toolBoolean}><Switch checked={constant === true} label={name} onChange={on => set(name, { type: 'literal', value: on })} /></span>
            : kind === 'enum' ? <EnumSelect className={editorCss.input} label={name} value={selected < 0 ? null : String(selected)} aria-invalid={required && !value || undefined}
              onChange={next => set(name, next === '' ? undefined : { type: 'literal', value: options[Number(next)] })}
              options={[{ value: '', label: tx('workflows:tool.unset') }, ...options.map((item, index) => ({ value: String(index), label: item || '""' }))]} />
              : <ConstantInput deadline={deadline} kind={kind} name={name} value={constant} invalid={required && !value}
                wrapped={tool.node.arguments.type !== 'literal'} address={tool.node.arguments.type === 'literal' ? tool.at('arguments', 'value', { key: name }) : address} />}
      </div>}
  </div>;
}

function ConstantInput({ kind, name, value, invalid, address, wrapped, deadline }: {
  deadline: boolean;
  kind: 'integer' | 'number' | 'json'; name: string; value: unknown; invalid: boolean; address: FieldAddress; wrapped: boolean;
}) {
  const tx = useTranslation(), describe = useFieldError(), errorId = useId();
  const location = { ...address, role: wrapped ? 'literal' as const : 'optional' as const };
  const field = useFieldDraft({ address: location, canonical: value === undefined ? '' : JSON.stringify(value, null, 2), command: (document, text) => {
    if (!fieldValue(document, location)) return { status: 'rejected', error: { kind: 'missing' } };
    if (deadline) {
      const seconds = bashSeconds(text);
      if (seconds === undefined) return { status: 'rejected', error: { kind: 'number' } };
      return { status: 'applied', document: setField(document, location, seconds) };
    }
    if (!text.trim()) {
      const parent = { ...location, role: 'value' as const, path: location.path.slice(0, -1) };
      const { [name]: _removed, ...fields } = schemaObject(fieldValue(document, parent)?.value)!;
      return { status: 'applied', document: setField(document, parent, fields) };
    }
    const reading = readJson(text);
    if (!reading.ok) return { status: 'rejected', error: { kind: reading.reason } };
    if (kind !== 'json' && (typeof reading.value !== 'number' || kind === 'integer' && !Number.isInteger(reading.value)))
      return { status: 'rejected', error: { kind: 'syntax' } };
    return { status: 'applied', document: setField(document, location, reading.value) };
  } });
  const error = deadline && (field.error?.kind === 'number' || !field.error && bashSeconds(field.text) === undefined)
    ? tx('workflows:tool.bash-timeout-invalid') : describe(field.error);
  return <div onBlur={kind === 'json' ? field.apply : undefined} onKeyDown={event => {
    if (kind === 'json' && event.key === 'Enter' && (event.ctrlKey || event.metaKey) && !event.nativeEvent.isComposing) field.apply();
  }}>
    {kind === 'json'
      ? <JsonCodeEditor label={tx('workflows:tool.json')} value={field.text} minHeight={96} onChange={field.change} error={error} />
      : <TextInput unstyled className={editorCss.input} data-workflow-field={encodeField(location)} inputMode={kind === 'integer' ? 'numeric' : 'decimal'} aria-label={name} aria-required={deadline || undefined} aria-describedby={error ? errorId : undefined} aria-invalid={!!error || invalid || undefined} value={field.text}
        onChange={event => field.change(event.target.value)} onBlur={field.apply} onKeyDown={event => { if (event.key === 'Enter' && !event.nativeEvent.isComposing) field.apply(); }} />}
    {error && <small id={errorId} className={editorCss.hintError} role="alert">{error}</small>}
    <ConflictActions field={field} />
  </div>;
}

function ToolOutputs(props: PanelProps & { tool: ToolNode }) {
  const tx = useTranslation(), { node } = props.tool, [open, setOpen] = useState(false);
  const schema = node.result.type === 'json' ? schemaObject(node.result.schema) : undefined, fields = Object.entries(schemaObject(schema?.properties) ?? {});
  return <section className={editorCss.group} aria-label={tx('workflows:prompt.output-variables')}>
    <h3 className={editorCss.groupHeading}>
      <button type="button" className={editorCss.outputToggle} aria-expanded={open} onClick={() => setOpen(value => !value)}>{tx('workflows:prompt.output-variables')}<IconChevronDownOutline14 /></button>
    </h3>
    {open && <dl className={editorCss.outputVars}>
      {node.result.type === 'text'
        ? <div><dt><b>{/* i18n-raw: native output field name */ 'text'}</b><code>{/* i18n-raw: JSON Schema type name */ 'string'}</code></dt><dd>{tx('workflows:tool.output-text')}</dd></div>
        : fields.map(([name, value]) => { const field = schemaObject(value); return <div key={name}>
          <dt><b>{name}</b><code>{String(field?.type ?? '?')}</code></dt>{typeof field?.description === 'string' && <dd>{field.description}</dd>}
        </div>; })}
    </dl>}
  </section>;
}
