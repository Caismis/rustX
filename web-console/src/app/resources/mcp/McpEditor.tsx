import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { createPortal, flushSync } from 'react-dom';
import type { McpWrite, SourceScope, SourceSettings } from '../../../../../protocol/app-server/v107';
import { useTranslation } from '../../../locale/react';
import { mcpTransport } from '../../../bindings/mcp';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { SegmentedControl, SegmentedControlItem } from '@/components/ui/segmented-control';
import { DefinitionNotice, UnitOutcomeNotice, usePageTransaction, useUnitEditing } from '../../settings/forms/bridge';
import { documentAuthoring } from '../../settings/projection';
import type { McpFieldBuffers, McpFocus } from '../types';
import { ConfirmAction } from '../../settings/primitives/aria';
import { McpAccount } from './McpAuthentication';
import { McpFormFields } from './McpFormFields';
import { validAuth } from './form-values';
import { formatMcpJson, parseMcpJson } from './json';
import { JsonCodeEditor } from '../../../presentation/primitives/JsonCodeEditor';
import { mcpCss } from './mcpCss';

interface EditorProps {
  source: SourceSettings; scope: SourceScope; focus: McpFocus; modeSlot?: HTMLElement | null; active?: boolean; onCreated?: (name: string) => void; close: () => void;
}

export function McpEditor(props: EditorProps) {
  const { source, scope } = props;
  const tx = useTranslation();
  const document = documentAuthoring(scope === 'user' ? source.user_mcp : source.workspace_mcp);
  if (document.state !== 'structured') return <p role="alert" className={mcpCss.error}>{document.state === 'malformed' ? document.diagnostic : tx('settings:source.not-loaded')}</p>;
  return <Editor {...props} document={document}/>;
}
function Editor({ scope, focus, modeSlot, active = true, onCreated, close, document }: EditorProps & {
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
  const entry = Object.hasOwn(document.document, name) ? document.document[name] : undefined;
  const authored = scope === 'workspace' && entry?.definition.inherit ? undefined : entry;
  const unit = useUnitEditing<McpWrite>({ draftKey: focus.name ? undefined : JSON.stringify(['create-mcp', name]),
    authored, revision: document.revision,
    onSaved: () => {
      if (authored?.definition.auth?.kind === 'oauth' && onCreated) onCreated(name);
      else close();
    },
    blank: {definition:{type:'stdio',command:'',args:[]},retained_env:[],retained_headers:[]}, mutation: value => ({kind:'mcp',id:name,authored:value}) });
  const card = useRef<HTMLFormElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(() => { heading.current?.focus({ preventScroll: true }); }, []);
  const [invalidFields, setInvalidFields] = useState<McpFieldBuffers>({});
  const validity = useCallback(<K extends keyof McpFieldBuffers,>(field: K, invalidText?: McpFieldBuffers[K]) => setInvalidFields(current => {
    if (current[field] === invalidText) return current;
    const next = { ...current };
    if (invalidText === undefined) delete next[field];
    else next[field] = invalidText;
    return next;
  }), []);
  const value = pendingImport?.value ?? unit.displayed;
  const retainedBearer = value.definition.auth?.kind === 'stored_bearer' && value.bearer_token == null ? value.definition.auth : undefined;
  const needsToken = retainedBearer && (authored?.definition.url !== value.definition.url ||
    authored?.definition.auth?.kind !== 'stored_bearer' || authored.definition.auth.grant !== retainedBearer.grant);
  const validFields = mcpTransport(value.definition) === 'http'
    ? !needsToken && invalidFields.headers === undefined && validAuth(value, scope) : invalidFields.args === undefined && invalidFields.env === undefined;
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
    setJsonEdit(current => current ? { ...current, text }
      : { text, revision: document.revision, startedClean: !unit.draft });
    setImports({}); setError('');
  };
  const changeName = (next: string) => {
    if (next === name) return;
    if (unit.draft) { setPendingImport({ value: unit.displayed, revision: document.revision }); unit.discard(); }
    setName(next);
  };
  const importValue = (id: string, next: McpWrite) => {
    if (reviewNeeded) return;
    if (focus.name && id && id !== focus.name) {setError(tx('settings:mcp.name-mismatch'));return;}
    const nextName = focus.name ?? (id || name);
    if (nextName !== name && unit.draft) unit.discard();
    const sameIdentity = nextName === name;
    const http = mcpTransport(next.definition) === 'http';
    // A raw-only transaction's seed may predate review. Retain credentials
    // from the currently observed definition unless the draft names them.
    const retain: McpWrite | undefined = jsonEdit?.startedClean ? authored : value;
    setPendingImport({revision: jsonEdit?.revision ?? document.revision, value: {...next,
      bearer_token: sameIdentity && next.definition.auth?.kind === 'stored_bearer' && retain?.definition.auth?.kind === 'stored_bearer'
        && next.definition.auth.grant === retain.definition.auth.grant && next.definition.url === retain.definition.url ? retain.bearer_token : undefined,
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
    } catch {  }
  }
  const blocked = unit.busy || unit.awaitingObservation;
  const canWrite = !blocked && unit.admitted && !reviewNeeded;
  const submitRemovalRef = useRef<(() => void) | undefined>(undefined);
  submitRemovalRef.current = canWrite ? () => unit.submit(true) : undefined;
  const footerLeading = useMemo(() => active && focus.name && unit.authoredPresent
    ? <span data-removal={restoresInherited?'override-removal':'authored-removal'}><ConfirmAction
        label={removalLabel} triggerText={tx(restoresInherited?'settings:models.restore':'settings:copy.delete')}
        title={tx(restoresInherited?'settings:bridge.use-the-global-default-for-value':'settings:mcp.remove-confirm',{p0:identityTitle})}
        description={tx(restoresInherited?'settings:forms.restore-help':'settings:mcp.remove-help')}
        confirm={removalLabel} tone={restoresInherited?'restore':'destructive'} settle={card} disabled={!canWrite}
        onConfirm={() => submitRemovalRef.current?.()}/></span>
    : undefined, [active, focus.name, unit.authoredPresent, restoresInherited, removalLabel, identityTitle, canWrite, tx]);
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
      const { permissions: _permissions, tools: _tools, selection: _selection, resources: _resources, paused: _paused, ...connection } = draft.definition;
      unit.edit({
        definition: {
          ...connection,
          selection: authored.definition.selection,
          resources: authored.definition.resources,
          paused: authored.definition.paused,
          ...(authored.definition.permissions !== undefined ? { permissions: authored.definition.permissions } : {}),
          ...(authored.definition.tools !== undefined ? { tools: authored.definition.tools } : {}),
        },
        bearer_token: draft.bearer_token,
        retained_env: sameTransport ? authored.retained_env ?? [] : [],
        retained_headers: sameTransport ? authored.retained_headers ?? [] : [],
      });
    }
  };
  const commitJson = () => {
    if (reviewNeeded && (jsonEdit || pendingImport)) return false;
    if (mode !== 'json') return complete && validFields;
    if (json === formatted) return undefined;
    flushSync(() => applyJson());
    return jsonReady;
  };
  const localDirty = !!jsonEdit || !!pendingImport || Object.keys(invalidFields).length > 0
    || (!focus.name && (!!name || !!unit.intent));
  const commitJsonRef = useRef(commitJson);
  commitJsonRef.current = commitJson;
  const discardRef = useRef(discard);
  discardRef.current = discard;
  useEffect(() => {
    return setLocal?.(localDirty, undefined,
      () => { discardRef.current(); if (!focus.name) close(); },
      () => commitJsonRef.current());
  }, [setLocal, localDirty, focus.name]);
  const modes = (
    <SegmentedControl size="sm" role="group" aria-label={tx('settings:mcp.form')}>
      <SegmentedControlItem type="button" disabled={blocked} aria-pressed={mode === 'form'} onClick={() => chooseMode('form')}>{tx('settings:mcp.form')}</SegmentedControlItem>
      <SegmentedControlItem type="button" disabled={blocked || duplicate || !validFields || !unit.writable} aria-pressed={mode === 'json'} onClick={() => chooseMode('json')}>JSON</SegmentedControlItem>
    </SegmentedControl>
  );
  return <>
    {modeSlot !== undefined ? <>
      <h3 ref={heading} tabIndex={-1} className="sr-only">{title}</h3>
      {modeSlot && createPortal(modes, modeSlot)}
    </> : <div className={mcpCss.editorHeader}>
      <h3 ref={heading} tabIndex={-1} className={mcpCss.editorHeading}>{title}</h3>
      {modes}
    </div>}
    <form ref={card} tabIndex={-1} className={mcpCss.form} aria-label={title} data-definition={unit.definition} onSubmit={event => event.preventDefault()}>
      <fieldset disabled={blocked} className={mcpCss.formBody}>
        <DefinitionNotice unit={unit}/>
        {duplicate && <p role="alert" className={mcpCss.error}>{tx('settings:mcp.duplicate')}</p>}
        {mode === 'json' ? <>
          <JsonCodeEditor label={tx('settings:mcp.json')} value={json} allowEmpty={false} minHeight={280}
            error={error ? tx('settings:mcp.invalid-json',{error}) : ''} onChange={updateJson}/>
          <p className={mcpCss.hintCls}>{tx('settings:mcp.json-help')}</p>
          {Object.keys(imports).length > 1 && <div className={mcpCss.actions}>{Object.entries(imports).map(([id,data]) => <Button key={id} variant="outline" size="sm" disabled={reviewNeeded} onClick={() => importValue(id,data)}>{id}</Button>)}</div>}
        </> : <fieldset className={mcpCss.formBody}>
          {needsToken && <p role="alert" className={mcpCss.error}>{tx('settings:mcp.replace-token')}</p>}
          <McpFormFields key={formReset} value={value} change={unit.edit} invalidFields={invalidFields} validity={validity} disabled={duplicate || !unit.writable}
            identity={<label className={mcpCss.fieldLabel}>{tx('settings:mcp.name')}<Input className="h-9 text-[13px] sm:text-[13px]" value={name} placeholder={tx('settings:mcp.name-placeholder')}
              disabled={!!focus.name || reviewNeeded} onChange={event => changeName(event.target.value.trim())}/></label>}/>
          {focus.name && authored && !reviewNeeded && unit.writable &&
            <McpAccount id={focus.name} saved={authored} value={value} />}
        </fieldset>}
        {unit.override && <div className={mcpCss.notice}><p className={mcpCss.hintCls}>{tx('settings:mcp.inherited')}</p><Button type="button" variant="default" size="sm" onClick={unit.override}>{tx('settings:bridge.override')}</Button></div>}
        {reviewNeeded && <div className={mcpCss.notice}><p role="status" className={mcpCss.hintCls}>{tx(unit.committed && !unit.draft && !pendingImport && !jsonEdit ? 'settings:forms.committed-changed-elsewhere' : 'settings:mcp.review')}</p><Button variant="outline" size="sm" onClick={review}>{tx('settings:bridge.use-reviewed-revision')}</Button></div>}
        <UnitOutcomeNotice title={identityTitle} outcome={unit.outcome}/>
        {error && mode !== 'json' && <p role="alert" className={mcpCss.error}>{tx('settings:mcp.invalid-json',{error})}</p>}
      </fieldset>
    </form>
  </>;
}
