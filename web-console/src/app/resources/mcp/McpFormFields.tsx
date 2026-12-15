import { useEffect, useRef, useState, type ReactNode } from 'react';
import { ChevronRightIcon } from 'lucide-react';
import type { McpWrite } from '../../../../../protocol/app-server/v93';
import { useTranslation } from '../../../locale/react';
import { mcpTransport } from '../../../bindings/mcp';
import { Input } from '@/components/ui/input';
import { Choice } from '../../settings/primitives/aria';
import { JsonCodeEditor } from '../../../presentation/primitives/JsonCodeEditor';
import type { McpFieldBuffers } from '../types';
import { formatArguments, parseArguments, formatReferences, parseReferences } from './form-values';
import { mcpCss } from './mcpCss';

/** Intermediate text stays in the field; every valid value goes straight to
 * the native-source transaction draft. Invalid text blocks Save and JSON. */
function DraftText<T>({ value, format, parse, change, validity, field, invalidText, label, error, placeholder, json = false }: {
  value: T; format: (value: T) => string; parse: (text: string) => T; change: (value: T) => void;
  validity: (field: keyof McpFieldBuffers, invalidText?: string) => void; field: keyof McpFieldBuffers;
  invalidText?: string; label: string; error: string; placeholder: string; json?: boolean;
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
  if (json) return <JsonCodeEditor label={label} value={text} placeholder={placeholder} error={invalid ? error : ''} onChange={update} minHeight={112} />;
  return <label className={mcpCss.fieldLabel}>{label}
    <Input className="h-9 text-[13px] sm:text-[13px]" value={text} placeholder={placeholder} aria-invalid={invalid || undefined} onChange={event => update(event.target.value)}/>
    {invalid && <span role="alert" className={mcpCss.error}>{error}</span>}
  </label>;
}

export function McpFormFields({ value, change, invalidFields, validity, identity, disabled }: {
  value: McpWrite; change: (value: McpWrite) => void; invalidFields: McpFieldBuffers;
  validity: (field: keyof McpFieldBuffers, invalidText?: string) => void;
  identity: ReactNode; disabled: boolean;
}) {
  const tx = useTranslation(), definition = value.definition, http = mcpTransport(definition) === 'http';
  const patch = (next: Partial<McpWrite['definition']>) => change({...value, definition: {...definition, ...next}});
  return <>
    <div className={mcpCss.top}>{identity}
      <div className={mcpCss.short}><Choice label={tx('settings:mcp.type')} value={http ? 'http' : 'stdio'} disabled={disabled}
        options={[[ 'stdio', tx('settings:mcp.stdio') ],[ 'http', 'HTTP' ]]}
        onChange={next => {
          if (next === (http ? 'http' : 'stdio')) return;
          const rules = {
            ...(definition.permissions !== undefined ? { permissions: definition.permissions } : {}),
            ...(definition.tools !== undefined ? { tools: definition.tools } : {}),
          };
          change({
            definition: next === 'http' ? { type: 'http', url: '', ...rules } : { type: 'stdio', command: '', args: [], ...rules },
            retained_env: [],
            retained_headers: [],
          });
        }}/></div>
    </div>
    <fieldset className={mcpCss.formBody} disabled={disabled}>
      {http ? <label className={mcpCss.fieldLabel}>{tx('settings:mcp.url')}<Input className="h-9 text-[13px] sm:text-[13px]" value={definition.url ?? ''} placeholder={tx('settings:mcp.url-placeholder')} onChange={event => patch({url:event.target.value})}/></label>
        : <>
          <label className={mcpCss.fieldLabel}>{tx('settings:mcp.command')}<Input className="h-9 text-[13px] sm:text-[13px]" value={definition.command ?? ''} placeholder={tx('settings:mcp.command-placeholder')} onChange={event => patch({command:event.target.value})}/></label>
          <DraftText field="args" invalidText={invalidFields.args} label={tx('settings:mcp.arguments')} value={definition.args ?? []} format={formatArguments} parse={parseArguments}
            change={args => patch({args})} validity={validity} error={tx('settings:mcp.args-error')} placeholder={tx('settings:mcp.args-placeholder')}/>
        </>}
      <details className={mcpCss.optionalMap} key={http ? 'http' : 'stdio'}>
        <summary className={mcpCss.optionalSummary}>
          <ChevronRightIcon className="size-3.5 transition-transform group-open:rotate-90" aria-hidden="true" />
          {tx(http ? 'settings:mcp.headers' : 'settings:mcp.env')}
        </summary>
        <div className="pt-2">
          <DraftText field={http ? 'headers' : 'env'} invalidText={http ? invalidFields.headers : invalidFields.env} label={tx(http ? 'settings:mcp.headers-json' : 'settings:mcp.env-json')} json
            value={(http ? definition.sensitive_headers : definition.sensitive_env) ?? {}} format={formatReferences} parse={parseReferences}
            change={references => patch(http ? {sensitive_headers:references} : {sensitive_env:references})} validity={validity}
            error={tx('settings:mcp.references-error')} placeholder={tx(http ? 'settings:mcp.headers-placeholder' : 'settings:mcp.env-placeholder')}/>
        </div>
      </details>
    </fieldset>
  </>;
}
