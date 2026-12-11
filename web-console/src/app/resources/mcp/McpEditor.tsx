import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { flushSync } from 'react-dom';
import type { McpWrite, SourceScope, SourceSettings } from '../../../../../protocol/app-server/v89';
import { useTranslation } from '../../../locale/react';
import { mcpTransport } from '../../../bindings/mcp';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { SegmentedControl, SegmentedControlItem } from '@/components/ui/segmented-control';
import { DefinitionNotice, UnitOutcomeNotice, usePageTransaction, useUnitEditing } from '../../settings/forms/bridge';
import { documentAuthoring } from '../../settings/projection';
import type { McpFieldBuffers, McpFocus } from '../types';
import { ConfirmAction } from '../../settings/primitives/aria';
import { McpFormFields } from './McpFormFields';
import { formatMcpJson, parseMcpJson } from './json';
import { JsonCodeEditor } from '../../../presentation/primitives/JsonCodeEditor';
import { mcpCss } from './mcpCss';

interface EditorProps {
  source: SourceSettings; scope: SourceScope; focus: McpFocus; scopeControl: ReactNode; close: () => void;
}

export function McpEditor(props: EditorProps) {
  const { source, scope } = props;
  const tx = useTranslation();
  const document = documentAuthoring(scope === 'user' ? source.user_mcp : source.workspace_mcp);
  if (document.state !== 'structured') return <p role="alert" className={mcpCss.error}>{document.state === 'malformed' ? document.diagnostic : tx('settings:source.not-loaded')}</p>;
  return <Editor {...props} document={document}/>;
}
function Editor({ scope, focus, scopeControl, close, document }: EditorProps & {
  document: Extract<ReturnType<typeof documentAuthoring<NonNullable<SourceSettings['user_mcp']['authored']>>>, {state:'structured'}>;
}) {
  const tx = useTranslation();
  const page = usePageTransaction();
  const setLocal = page?.setLocal;
  const setFooterLeading = page?.setFooterLeading;
  const [name, setName] = useState(focus.name ?? '');
  const [mode, setMode] = useState<'form' | 'json'>(focus.mode === 'json' ? 'json' : 'form');
  const [error, setError] = useState('');
  const [imports, setImports] = useState<Record<string,McpWrite>>({});
  const [pendingImport, setPendingImport] = useState<{ value: McpWrite; revision: string }>();
  const [jsonEdit, setJsonEdit] = useState<{ text: string; revision: string; startedClean: boolean }>();
  const [formReset, setFormReset] = useState(0);
  const authored = Object.hasOwn(document.document, name) ? document.document[name] : undefined;
  const unit = useUnitEditing<McpWrite>({ draftKey: focus.name ? undefined : JSON.stringify(['create-mcp', name]),
    authored, revision: document.revision,
    onSaved: close,
    blank: {definition:{type:'stdio',command:'',args:[]},retained_env:[],retained_headers:[]}, mutation: value => ({kind:'mcp',id:name,authored:value}) });
  const card = useRef<HTMLFormElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(() => { heading.current?.focus({ preventScroll: true }); }, []);
  const [invalidFields, setInvalidFields] = useState<McpFieldBuffers>({});
  const validity = useCallback((field: keyof McpFieldBuffers, invalidText?: string) => setInvalidFields(current => {
    if (current[field] === invalidText) return current;
    const next = { ...current };
    if (invalidText === undefined) delete next[field];
    else next[field] = invalidText;
    return next;
  }), []);
  const value = pendingImport?.value ?? unit.displayed;
  const validFields = mcpTransport(value.definition) === 'http'
    ? invalidFields.headers === undefined : invalidFields.args === undefined && invalidFields.env === undefined;
  const formatted = mode === 'json' ? formatMcpJson(name, jsonEdit?.startedClean ? authored ?? value : value) : '';
  const json = jsonEdit?.text ?? formatted;
  const reviewNeeded = unit.reviewNeeded
    || (jsonEdit !== undefined && jsonEdit.revision !== document.revision)
    || (pendingImport !== undefined && pendingImport.revision !== document.revision);
  const title = tx(focus.name ? 'settings:mcp.edit' : 'settings:mcp.new');
  const identityTitle = tx('settings:extension-detail.mcp-value',{p0:name});
  const restoresInherited = scope === 'workspace' && unit.shadowed !== undefined;
  const removalLabel = tx(restoresInherited ? 'settings:bridge.use-global-default-value' : 'settings:bridge.remove-value',{p0:identityTitle});
  const duplicate = !focus.name && !!authored && !(unit.submission && unit.outcome.kind === 'saved');
  const definition = value.definition;
  const complete = !!name && !duplicate && (definition.type === 'http' || definition.url != null
    ? !!definition.url && /^https?:\/\//.test(definition.url) : !!definition.command?.trim());
  const chooseMode = (next: 'form'|'json') => {
    if (next === mode) return;
    if (next === 'form') {
      if (jsonEdit && reviewNeeded) return;
      // An unchanged JSON view may represent an unfinished form. Switching
      // views must not force that draft through completed-import validation.
      if (json === formatted) {
        if (jsonEdit?.startedClean) unit.discard();
        setJsonEdit(undefined); setMode('form'); setError('');
      }
      else applyJson();
      return;
    }
    setMode(next); setError('');
  };
  const updateJson = (text: string) => {
    if (!unit.writable || duplicate) return;
    // Pin the revision at the first raw edit. The buffer stays page-local
    // until Save or Form imports it into the unit transaction.
    setJsonEdit(current => current ? { ...current, text }
      : { text, revision: document.revision, startedClean: !unit.draft });
    setImports({}); setError('');
  };
  const changeName = (next: string) => {
    if (next === name) return;
    // Move only this unsaved creation draft. Its transaction is separate
    // from an existing server's editor even if the names overlap.
    if (unit.draft) { setPendingImport({ value: unit.displayed, revision: document.revision }); unit.discard(); }
    setName(next);
  };
  const importValue = (id: string, next: McpWrite) => {
    // Name selection happens before editing so the actor always owns the
    // resulting draft under its final identity.
    if (reviewNeeded) return;
    if (focus.name && id && id !== focus.name) {setError(tx('settings:mcp.name-mismatch'));return;}
    const nextName = focus.name ?? (id || name);
    if (nextName !== name && unit.draft) unit.discard();
    const sameIdentity = nextName === name;
    const http = mcpTransport(next.definition) === 'http';
    // A raw-only transaction's seed may predate review. Retain credentials
    // from the currently observed definition unless the draft names them.
    const retain = jsonEdit?.startedClean ? authored : value;
    setPendingImport({revision: jsonEdit?.revision ?? document.revision, value: {...next,
      retained_env:next.retained_env ?? (sameIdentity && !http ? retain?.retained_env ?? [] : []),
      retained_headers:next.retained_headers ?? (sameIdentity && http ? retain?.retained_headers ?? [] : []),
    }});
    setImports({}); setJsonEdit(undefined); setName(nextName); setMode('form'); setError('');
  };
  const applyJson = () => {
    if (reviewNeeded) return;
    try {
      const parsed = parseMcpJson(json), ids = Object.keys(parsed);
      if (ids.length === 1) importValue(ids[0], parsed[ids[0]]);
      else { setImports(parsed); setError(''); }
    } catch (cause) { setError(String(cause)); }
  };
  // A layout effect so a synchronous page Save (flushSync through commitJson)
  // sees the seeded draft under the renamed identity in the same commit.
  useLayoutEffect(() => {
    if (pendingImport && !duplicate && unit.writable && !reviewNeeded) {
      unit.edit(pendingImport.value); setPendingImport(undefined);
    }
  }, [pendingImport, name, duplicate, unit.writable, reviewNeeded]);

  let jsonReady = false;
  const jsonDirty = json !== formatted || unit.draft && !jsonEdit?.startedClean;
  if (mode === 'json' && jsonDirty) {
    try {
      const entries = Object.entries(parseMcpJson(json));
      if (entries.length === 1) {
        const id = entries[0][0] || name;
        jsonReady = !!id && (focus.name ? id === focus.name : !Object.hasOwn(document.document, id));
      }
    } catch { /* Invalid text remains editable; never submit a prior value. */ }
  }
  const blocked = unit.busy || unit.awaitingObservation;
  const canWrite = !blocked && unit.admitted && !reviewNeeded;
  // The delete affordance belongs to the page footer's left slot, which
  // whoever mounts the footer renders — the editor only publishes it. Confirming
  // the modal submits the removal directly.
  const submitRemovalRef = useRef<(() => void) | undefined>(undefined);
  submitRemovalRef.current = canWrite ? () => unit.submit(true) : undefined;
  const footerLeading = useMemo(() => focus.name && unit.authoredPresent
    ? <span data-removal={restoresInherited?'override-removal':'authored-removal'}><ConfirmAction
        label={removalLabel} triggerText={tx(restoresInherited?'settings:models.restore':'settings:copy.delete')}
        title={tx(restoresInherited?'settings:bridge.use-the-global-default-for-value':'settings:mcp.remove-confirm',{p0:identityTitle})}
        description={tx(restoresInherited?'settings:forms.restore-help':'settings:mcp.remove-help')}
        confirm={removalLabel} tone={restoresInherited?'restore':'destructive'} settle={card} disabled={!canWrite}
        onConfirm={() => submitRemovalRef.current?.()}/></span>
    : undefined, [focus.name, unit.authoredPresent, restoresInherited, removalLabel, identityTitle, canWrite, tx]);
  useEffect(() => {
    setFooterLeading?.(footerLeading);
    return () => setFooterLeading?.(undefined);
  }, [setFooterLeading, footerLeading]);
  const resetBuffers = () => {
    setJsonEdit(undefined); setPendingImport(undefined); setImports({}); setError('');
    setInvalidFields({});
    setFormReset(current => current + 1);
  };
  const discard = () => { resetBuffers(); unit.discard(); };
  const review = () => {
    if (jsonEdit) setJsonEdit({ ...jsonEdit, revision: document.revision });
    if (pendingImport) setPendingImport({ ...pendingImport, revision: document.revision });
    const draft = mode === 'form' && !jsonEdit && !pendingImport && unit.draft ? unit.displayed : undefined;
    unit.review();
    if (draft && authored) {
      const sameTransport = mcpTransport(draft.definition) === mcpTransport(authored.definition);
      const { permissions: _permissions, tools: _tools, ...connection } = draft.definition;
      unit.edit({
        definition: {
          ...connection,
          ...(authored.definition.permissions !== undefined ? { permissions: authored.definition.permissions } : {}),
          ...(authored.definition.tools !== undefined ? { tools: authored.definition.tools } : {}),
        },
        retained_env: sameTransport ? authored.retained_env ?? [] : [],
        retained_headers: sameTransport ? authored.retained_headers ?? [] : [],
      });
    }
  };
  // The page transaction's Save runs this first: `false` vetoes while the
  // buffers aren't saveable; a complete JSON buffer becomes the unit draft
  // synchronously before the page walks registered units.
  const commitJson = () => {
    if (reviewNeeded && (jsonEdit || pendingImport)) return false;
    if (mode !== 'json') return complete && validFields;
    if (json === formatted) return undefined;
    // Synchronous so the import's rename + draft land before the page walks
    // its registered units — a rejected JSON never reaches this line.
    flushSync(() => applyJson());
    return jsonReady;
  };
  const localDirty = !!jsonEdit || !!pendingImport || Object.keys(invalidFields).length > 0
    || (!focus.name && (!!name || !!unit.intent));
  // setLocal's deps can't cover every value the veto reads, so it is invoked
  // through a ref: the page's Save always judges the latest buffers.
  const commitJsonRef = useRef(commitJson);
  commitJsonRef.current = commitJson;
  const discardRef = useRef(discard);
  discardRef.current = discard;
  useEffect(() => {
    // Canceling a creation also leaves the detail: there is nothing left to
    // discard to, and the list is where an aborted creation returns. The
    // returned unregistration releases this editor's slot on unmount so a
    // dead buffer cannot keep vetoing the page's Save.
    return setLocal?.(localDirty, undefined,
      () => { discardRef.current(); if (!focus.name) close(); },
      () => commitJsonRef.current());
  }, [setLocal, localDirty, focus.name]);
  return <>
    <div className={mcpCss.editorHeader}>
      <div className="min-w-0">
        <h3 ref={heading} tabIndex={-1} className={mcpCss.editorHeading}>{title}</h3>
        <p className={mcpCss.editorSubheading}>{tx('settings:mcp.form-help')}</p>
      </div>
      <SegmentedControl size="sm" role="group" aria-label={tx('settings:mcp.form')}>
        <SegmentedControlItem type="button" disabled={blocked} aria-pressed={mode === 'form'} onClick={() => chooseMode('form')}>{tx('settings:mcp.form')}</SegmentedControlItem>
        <SegmentedControlItem type="button" disabled={blocked || duplicate || !validFields || !unit.writable} aria-pressed={mode === 'json'} onClick={() => chooseMode('json')}>JSON</SegmentedControlItem>
      </SegmentedControl>
    </div>
    <form ref={card} tabIndex={-1} className={mcpCss.form} aria-label={title} data-definition={unit.definition} onSubmit={event => event.preventDefault()}>
      <fieldset disabled={blocked} className={mcpCss.formBody}>
        <DefinitionNotice unit={unit}/>
        <div className={mcpCss.sectionHead}>
          <h4 className={mcpCss.sectionTitle}>{tx('settings:mcp.connection')}</h4>
          <div className={mcpCss.scope}><span>{tx('settings:mcp.scope')}</span><Badge variant="outline" size="sm">{scopeControl}</Badge></div>
        </div>
        {duplicate && <p role="alert" className={mcpCss.error}>{tx('settings:mcp.duplicate')}</p>}
        {mode === 'json' ? <>
          <JsonCodeEditor label={tx('settings:mcp.json')} value={json} allowEmpty={false} minHeight={280}
            error={error ? tx('settings:mcp.invalid-json',{error}) : ''} onChange={updateJson}/>
          <p className={mcpCss.hintCls}>{tx('settings:mcp.json-help')}</p>
          {Object.keys(imports).length > 1 && <div className={mcpCss.actions}>{Object.entries(imports).map(([id,data]) => <Button key={id} variant="outline" size="coss-sm" disabled={reviewNeeded} onClick={() => importValue(id,data)}>{id}</Button>)}</div>}
        </> : <fieldset className={mcpCss.formBody}>
          <McpFormFields key={formReset} value={value} change={unit.edit} invalidFields={invalidFields} validity={validity} disabled={duplicate || !unit.writable}
            identity={<label className={`${mcpCss.fieldLabel} ${mcpCss.topIdentity}`}>{tx('settings:mcp.name')}<Input className="text-[13px]" value={name} placeholder={tx('settings:mcp.name-placeholder')}
              disabled={!!focus.name || reviewNeeded} onChange={event => changeName(event.target.value.trim())}/></label>}/>
        </fieldset>}
        {unit.override && <div className={mcpCss.notice}><p className={mcpCss.hintCls}>{tx('settings:mcp.inherited')}</p><Button type="button" variant="default" size="coss-sm" onClick={unit.override}>{tx('settings:bridge.override')}</Button></div>}
        {reviewNeeded && <div className={mcpCss.notice}><p role="status" className={mcpCss.hintCls}>{tx(unit.committed && !unit.draft && !pendingImport && !jsonEdit ? 'settings:forms.committed-changed-elsewhere' : 'settings:mcp.review')}</p><Button variant="outline" size="coss-sm" onClick={review}>{tx('settings:bridge.use-reviewed-revision')}</Button></div>}
        <UnitOutcomeNotice title={identityTitle} outcome={unit.outcome}/>
        {error && mode !== 'json' && <p role="alert" className={mcpCss.error}>{tx('settings:mcp.invalid-json',{error})}</p>}
      </fieldset>
    </form>
  </>;
}
