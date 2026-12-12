import clsx from 'clsx';
import type { ReactNode } from 'react';
import { useTranslation } from '../../../../../locale/react';
import { CONTENT_PAGE_BYTES, contentLiteral } from '../../../document/content';
import type { Value } from '../../../document/model';
import { editorCss } from '../editorCss';
import { DraftTextField, JsonField, NumberField } from '../forms/fields';
import { ReferencePicker } from '../forms/ReferencePicker';
import { ValueEditor } from '../forms/ValueEditor';
import { DataOutputs, DataSection } from './DataFields';
import { dataPanelsCss } from './dataPanelsCss';
import { useNode, type PanelProps } from './shared';

function ContentInput({ label, choices, select, children }: {
  label: string;
  children: ReactNode;
  choices: { name: string; active: boolean; value: Value }[];
  select: (value: Value) => void;
}) {
  return <div role="group" aria-label={label}>
    <div className={editorCss.kindRow}>
      {choices.map(({ name, active, value }) => <button key={name} type="button" aria-pressed={active}
        className={clsx(editorCss.chip, active && editorCss.chipActive)} onClick={() => { if (!active) select(value); }}>
        {name}
      </button>)}
    </div>
    {children}
  </div>;
}

export function ReadContentPanel(props: PanelProps) {
  const tx = useTranslation(), { node, at, update } = useNode(props, 'read_content');
  const { source, offset } = node, literal = contentLiteral(source);
  const sourceLabel = tx('workflows:content.source'), offsetLabel = tx('workflows:content.offset');
  const reference = (field: 'source' | 'offset', path: string[]) => (
    <div className={dataPanelsCss.input} data-empty={!path.length || undefined}>
      <ReferencePicker token address={at(field)} path={path} edit={props.edit} />
    </div>
  );
  return <div className={dataPanelsCss.panel}>
    <DataSection title={sourceLabel} required>
      <ContentInput label={sourceLabel} select={source => update(current => ({ ...current, source }), at('source'))} choices={[
        { name: tx('workflows:value.reference'), active: source.type === 'reference', value: { type: 'reference', path: [] } },
        { name: tx('workflows:content.inline'), active: literal?.type === 'inline', value: { type: 'literal', value: { type: 'inline', text: '' } } },
        { name: tx('workflows:content.artifact'), active: literal?.type === 'artifact', value: { type: 'literal', value: { type: 'artifact', artifact_id: '', bytes: 0, sha256: '' } } },
      ]}>
        {source.type === 'reference' && <>
          {reference('source', source.path)}
          <p className={dataPanelsCss.help}>{tx('workflows:content.source-hint')} <code className="break-all">{/* i18n-raw: native ContentRef schema for the Start input editor */ '{"type":"object","x-rustx-content-ref":true}'}</code></p>
        </>}
        {literal?.type === 'inline' && <DraftTextField multiline label={tx('workflows:content.inline')} value={literal.text} address={at('source', 'value', 'text')} />}
        {literal?.type === 'artifact' && <>
          <DraftTextField label={tx('workflows:content.artifact-id')} value={literal.artifact_id} address={at('source', 'value', 'artifact_id')} />
          <NumberField label={tx('workflows:content.bytes')} value={literal.bytes} address={at('source', 'value', 'bytes')} />
          <DraftTextField label={tx('workflows:content.sha256')} value={literal.sha256} address={at('source', 'value', 'sha256')} />
          <p className={dataPanelsCss.help}>{tx('workflows:content.artifact-hint')}</p>
        </>}
        {source.type === 'literal' && !literal && <JsonField label={tx('workflows:value.literal-json')} value={source.value} address={at('source', 'value')} />}
        {source.type !== 'literal' && source.type !== 'reference' && <ValueEditor label={sourceLabel} value={source} address={at('source')} edit={props.edit} />}
      </ContentInput>
    </DataSection>
    <DataSection title={tx('workflows:content.range')} required>
      <ContentInput label={offsetLabel} select={offset => update(current => ({ ...current, offset }), at('offset'))} choices={[
        { name: tx('workflows:tool.constant'), active: offset.type === 'literal', value: { type: 'literal', value: 0 } },
        { name: tx('workflows:value.reference'), active: offset.type === 'reference', value: { type: 'reference', path: [] } },
      ]}>
        {offset.type === 'reference' ? <>
          <span className={editorCss.fieldLabel}>{offsetLabel}</span>
          {reference('offset', offset.path)}
          <p className={dataPanelsCss.help}>{tx('workflows:content.offset-hint')}</p>
        </> : offset.type === 'literal' && typeof offset.value === 'number' ? (
          <NumberField label={offsetLabel} value={offset.value} address={at('offset', 'value')} hint={tx('workflows:content.offset-hint')} />
        ) : <ValueEditor label={offsetLabel} value={offset} address={at('offset')} edit={props.edit} />}
      </ContentInput>
      <NumberField label={tx('workflows:content.limit')} value={node.limit} address={at('limit')} min={1} max={CONTENT_PAGE_BYTES}
        hint={tx('workflows:content.limit-hint', { p0: CONTENT_PAGE_BYTES })} />
    </DataSection>
    <DataOutputs items={[
      { name: 'base64', type: 'string', description: tx('workflows:content.output-base64') },
      { name: 'next_offset', type: 'integer', description: tx('workflows:content.output-next') },
      { name: 'bytes', type: 'integer', description: tx('workflows:content.output-bytes') },
      { name: 'eof', type: 'boolean', description: tx('workflows:content.output-eof') },
    ]} />
  </div>;
}
