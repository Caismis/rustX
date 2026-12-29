import { useEffect, useRef, useState, type ReactNode } from 'react';
import { PlusIcon, XIcon } from 'lucide-react';
import { Button } from '@/components/ui/button';
import type { McpWrite } from '../../../../../protocol/app-server/v108';
import { useTranslation } from '../../../locale/react';
import { mcpTransport } from '../../../bindings/mcp';
import { Input } from '@/components/ui/input';
import { SegmentedControl, SegmentedControlItem } from '@/components/ui/segmented-control';
import type { McpFieldBuffers, McpValidity } from '../types';
import { formatArguments, parseArguments, validReference } from './form-values';
import { McpAuthentication } from './McpAuthentication';
import { mcpCss } from './mcpCss';

function DraftText<T>({ value, format, parse, change, validity, field, invalidText, label, error, placeholder }: {
  value: T; format: (value: T) => string; parse: (text: string) => T; change: (value: T) => void;
  validity: McpValidity; field: 'args';
  invalidText?: string; label: string; error: string; placeholder: string;
}) {
  const encoded = format(value), reflected = useRef(encoded);
  const [text, setText] = useState(invalidText ?? encoded), [invalid, setInvalid] = useState(invalidText !== undefined);
  useEffect(() => {
    if (encoded === reflected.current) return;
    reflected.current = encoded; setText(encoded); setInvalid(false); validity(field);
  }, [encoded, field, validity]);
  useEffect(() => () => validity(field), [field, validity]);
  const update = (text: string) => {
    setText(text);
    try {
      const next = parse(text); reflected.current = format(next);
      setInvalid(false); validity(field); change(next);
    } catch { setInvalid(true); validity(field, text); }
  };
  return <label className={mcpCss.fieldLabel}>{label}
    <Input className="h-9 text-[13px] sm:text-[13px]" value={text} placeholder={placeholder} aria-invalid={invalid || undefined} onChange={event => update(event.target.value)}/>
    {invalid && <span role="alert" className={mcpCss.error}>{error}</span>}
  </label>;
}

export function McpFormFields({ value, change, invalidFields, validity, identity, disabled }: {
  value: McpWrite; change: (value: McpWrite) => void; invalidFields: McpFieldBuffers;
  validity: McpValidity;
  identity: ReactNode; disabled: boolean;
}) {
  const tx = useTranslation(), definition = value.definition, http = mcpTransport(definition) === 'http';
  const patch = (next: Partial<McpWrite['definition']>) => change({...value, definition: {...definition, ...next}});
  return <>
    {identity}
    <fieldset className={mcpCss.formBody} disabled={disabled}>
      <label className={mcpCss.fieldLabel}>{tx('settings:mcp.description')}
        <Input className="h-9 text-[13px] sm:text-[13px]" placeholder={tx('settings:mcp.description-placeholder')}
          value={definition.description ?? ''} onChange={event => patch({description: event.target.value || undefined})} />
      </label>
      <div className={mcpCss.fieldLabel}>
        {tx('settings:mcp.type')}
        <SegmentedControl role="group" aria-label={tx('settings:mcp.type')}>
          {(['stdio', 'http'] as const).map(type => <SegmentedControlItem className="min-w-20" key={type} type="button"
            aria-pressed={type === (http ? 'http' : 'stdio')} onClick={() => {
              if (type === (http ? 'http' : 'stdio')) return;
              validity(http ? 'headers' : 'env');
              const { description, permissions, tools, paused, resources, selection } = definition;
              change({
                definition: { description, permissions, tools, paused, resources, selection, ...(type === 'http' ? { type, url: '' } : { type, command: '', args: [] }) },
                retained_env: [], retained_headers: [],
              });
            }}>{type === 'http' ? 'URL' : tx('settings:mcp.stdio')}</SegmentedControlItem>)}
        </SegmentedControl>
      </div>
      {http ? <label className={mcpCss.fieldLabel}>{tx('settings:mcp.url')}<Input className="h-9 text-[13px] sm:text-[13px]" value={definition.url ?? ''} placeholder={tx('settings:mcp.url-placeholder')} onChange={event => patch({url:event.target.value})}/></label>
        : <>
          <label className={mcpCss.fieldLabel}>{tx('settings:mcp.command')}<Input className="h-9 text-[13px] sm:text-[13px]" value={definition.command ?? ''} placeholder={tx('settings:mcp.command-placeholder')} onChange={event => patch({command:event.target.value})}/></label>
          <DraftText field="args" invalidText={invalidFields.args} label={tx('settings:mcp.arguments')} value={definition.args ?? []} format={formatArguments} parse={parseArguments}
            change={args => patch({args})} validity={validity} error={tx('settings:mcp.args-error')} placeholder={tx('settings:mcp.args-placeholder')}/>
        </>}
      {http && <McpAuthentication value={value} change={change} />}
      <ReferenceFields key={http ? 'headers' : 'env'} http={http}
        value={(http ? definition.sensitive_headers : definition.sensitive_env) ?? {}}
        invalid={http ? invalidFields.headers : invalidFields.env}
        change={references => patch(http ? {sensitive_headers:references} : {sensitive_env:references})}
        validity={validity} />
    </fieldset>
  </>;
}

// Keep incomplete pairs out of the native map, including duplicate header names.
function ReferenceFields({ http, value, invalid, change, validity }: {
  http: boolean; value: Record<string, string>; invalid?: [string, string][];
  change: (references: Record<string, string>) => void;
  validity: McpValidity;
}) {
  const tx = useTranslation();
  const field = http ? 'headers' : 'env';
  const rows = invalid ?? Object.entries(value);
  const name = tx(http ? 'settings:mcp.header-name' : 'settings:mcp.variable-name');
  const normalize = (key: string) => http ? key.toLowerCase() : key;
  const validKey = (key: string, index: number, list: typeof rows) =>
    !!key.trim() && !/\s/.test(key) && list.findIndex(([other]) => normalize(other) === normalize(key)) === index;
  const update = (next: typeof rows) => {
    if (next.some(([key, reference], index) => !validKey(key, index, next) || !validReference(reference))) {
      validity(field, next);
      return;
    }
    validity(field);
    change(Object.fromEntries(next));
  };
  const edit = (index: number, row: [string, string]) => {
    const next = rows.slice();
    next[index] = row;
    update(next);
  };
  return <div className={mcpCss.fieldLabel}>
    {tx(http ? 'settings:mcp.headers' : 'settings:mcp.env')}
    {rows.map(([key, reference], index) => (
      <div key={index} className="grid grid-cols-[1fr_1.3fr_auto] gap-2 items-center">
        <Input aria-label={name} placeholder={tx(http ? 'settings:mcp.header-example' : 'settings:mcp.variable-example')} value={key}
          aria-invalid={!!key && !validKey(key, index, rows)}
          onChange={event => edit(index, [event.target.value, reference])} />
        <Input aria-label={tx('settings:mcp.reference')} placeholder={tx(http ? 'settings:mcp.header-reference' : 'settings:mcp.variable-reference')} value={reference}
          aria-invalid={!!reference && !validReference(reference)}
          onChange={event => edit(index, [key, event.target.value])} />
        <Button type="button" variant="ghost" size="icon-sm" aria-label={tx('settings:copy.delete')}
          onClick={() => update(rows.filter((_, i) => i !== index))}><XIcon aria-hidden="true" /></Button>
      </div>
    ))}
    {invalid && <span className={mcpCss.hintCls}>{tx('settings:mcp.references-error')}</span>}
    <Button type="button" variant="outline" className="w-full border-dashed" disabled={invalid !== undefined}
      onClick={() => update([...rows, ['', '']])}>
      <PlusIcon aria-hidden="true" />{tx(http ? 'settings:mcp.add-header' : 'settings:mcp.add-variable')}
    </Button>
  </div>;
}
