import { useState } from 'react';
import { Play, Check } from 'lucide-react';
import { Input } from '@/components/ui/input';
import { Button } from '@/components/ui/button';
import { Textarea } from '@/components/ui/textarea';
import { useTranslation } from '../../../locale/react';
import { EnumSelect } from '../../../presentation/primitives/EnumSelect';
import type { PythonFunction } from '../../../../../protocol/app-server/v103';

function object(value: unknown): value is Record<string, unknown> {
  return !!value && typeof value === 'object' && !Array.isArray(value);
}

function parseArgument(text: string): unknown {
  return JSON.parse(text, (_, value: unknown) => {
    if (typeof value === 'number' && (!Number.isFinite(value) || (Number.isInteger(value) && !Number.isSafeInteger(value)))) {
      throw new Error();
    }
    return value;
  });
}

export function argumentsFor(schema: unknown, values: Record<string, string>) {
  if (!object(schema) || !object(schema.properties)) {
    const input: unknown = parseArgument(values.json || '{}');
    if (!object(input)) throw new Error();
    return input;
  }
  const required = Array.isArray(schema.required) ? schema.required : [];
  return Object.fromEntries(
    Object.entries(schema.properties).flatMap(([key, spec]) => {
      const raw = Object.hasOwn(values, key) ? values[key] : '';
      if (!raw && !required.includes(key)) return [];
      if (object(spec) && spec.type === 'string') return [[key, raw]];
      const value: unknown = parseArgument(raw);
      if (
        object(spec) &&
        ((spec.type === 'integer' && !Number.isInteger(value)) ||
          (spec.type === 'number' && !Number.isFinite(value)) ||
          (spec.type === 'boolean' && typeof value !== 'boolean') ||
          (spec.type === 'array' && !Array.isArray(value)) ||
          (spec.type === 'object' && !object(value)))
      )
        throw new Error(key);
      return [[key, value]];
    }),
  );
}

export function Trial({
  tools,
  busy,
  disabled,
  run,
  output,
  reset,
}: {
  tools: PythonFunction[];
  busy: boolean;
  disabled: boolean;
  run: (name: string, args: Record<string, unknown>) => void;
  output?: string;
  reset: () => void;
}) {
  const tx = useTranslation();
  const [selected, select] = useState('');
  const [values, setValues] = useState<Record<string, string>>({});
  const [invalid, setInvalid] = useState(false);
  const tool = tools.find(item => item.name === selected) ?? tools[0];
  if (!tool) return <p>{tx('resources:python.empty')}</p>;
  const schema = tool.input_schema;
  const fields = object(schema) && object(schema.properties) ? schema.properties : undefined;
  return (
    <>
      <label className="grid gap-2 text-sm">
        {tx('resources:python.tool')}
        <EnumSelect
          label={tx('resources:python.tool')}
          disabled={busy}
          value={tool.name}
          onChange={value => {
            select(value);
            setValues({});
            reset();
            setInvalid(false);
          }}
          options={tools.map(({ name }) => ({ value: name, label: name }))}
        />
      </label>
      {tool.description && <p className="text-[13px] text-muted-foreground wrap-anywhere">{tool.description}</p>}
      <form
        className="grid min-w-0 gap-4"
        onSubmit={event => {
          event.preventDefault();
          try {
            run(tool.name, argumentsFor(schema, values));
          } catch {
            setInvalid(true);
          }
        }}
      >
        {Object.entries(fields ?? { json: { title: tx('resources:python.arguments') } }).map(([key, spec]) => {
          const title = object(spec) && typeof spec.title === 'string' ? spec.title : key;
          const type = object(spec) ? spec.type : undefined;
          const Field = !fields || type === 'object' ? Textarea : Input;
          return (
            <label key={key} className="grid min-w-0 gap-2 text-sm wrap-anywhere">
              {title}
              <Field
                disabled={busy}
                value={Object.hasOwn(values, key) ? values[key] : ''}
                placeholder={type === 'array' ? '[]' : typeof type === 'string' ? type : 'JSON'}
                onChange={event => {
                  setValues({ ...values, [key]: event.target.value });
                  reset();
                  setInvalid(false);
                }}
              />
            </label>
          );
        })}
        {invalid && (
          <p role="alert" className="text-destructive-foreground">
            {tx('resources:python.invalid')}
          </p>
        )}
        <Button type="submit" disabled={busy || disabled}>
          <Play />
          {tx('resources:python.run')}
        </Button>
      </form>
      {output !== undefined && (
        <div className="grid gap-3 border-t border-border pt-4" role="status">
          <strong className="flex items-center gap-2 text-success-foreground">
            <Check className="size-4" />
            {tx('resources:python.success')}
          </strong>
          <pre className="max-h-72 overflow-auto whitespace-pre-wrap font-mono text-[13px] wrap-anywhere">{output}</pre>
        </div>
      )}
    </>
  );
}
