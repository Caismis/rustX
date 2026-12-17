import { createContext, useContext, useRef, useState } from 'react';
import type { McpWrite, OauthAction, OauthResult, SourceTarget } from '../../../../../protocol/app-server/v97';
import { randomUuid } from '../../../../../protocol/app-server/random';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { SegmentedControl, SegmentedControlItem } from '@/components/ui/segmented-control';
import type { AppServerClient } from '../../../client/app-server';
import { sameValue, transportSelection, useClientSelector } from '../../../client/selectors';
import { useTranslation } from '../../../locale/react';
import { SourceContext } from '../../settings/source-context';
import { useReadSnapshot } from '../../useReadSnapshot';
import { authConflict, validAuth, validReference } from './form-values';
import { mcpCss } from './mcpCss';

export const McpAuthClient = createContext<AppServerClient | undefined>(undefined);

export function McpAuthentication({ id, value, patch }: {
  id: string; value: McpWrite;
  patch: (next: Partial<McpWrite['definition']>) => void;
}) {
  const tx = useTranslation();
  const client = useContext(McpAuthClient);
  const target = useContext(SourceContext)?.target;
  const { auth, url } = value.definition;
  const current = auth?.kind ?? 'none';
  const [invalidToken, setInvalidToken] = useState(false);
  return <div className={mcpCss.fieldLabel}>
    {tx('settings:mcp.auth')}
    <SegmentedControl role="group" aria-label={tx('settings:mcp.auth')}>
      {(['none', 'bearer', 'oauth'] as const).map(kind =>
        <SegmentedControlItem type="button" className="min-w-18 sm:min-w-24" key={kind} aria-pressed={current === kind}
          onClick={() => {
            if (current === kind) return;
            setInvalidToken(false);
            patch({auth: kind === 'none' ? undefined : kind === 'bearer' ? {kind, token: ''} : {kind, grant: randomUuid()}});
          }}>{tx(`settings:mcp.${kind}`)}</SegmentedControlItem>)}
    </SegmentedControl>
    {authConflict(value) ? <span role="alert" className={mcpCss.error}>{tx('settings:mcp.conflict')}</span>
      : auth?.kind === 'bearer' ? <label className={mcpCss.fieldLabel}>{tx('settings:mcp.token')}
        <Input spellCheck={false} autoComplete="off" autoCapitalize="none" value={auth.token} placeholder={tx('settings:mcp.token-example')}
          aria-invalid={invalidToken || (!!auth.token && !validReference(auth.token))}
          onChange={event => {
            const name = event.target.value;
            const invalid = !!name && name !== '$' && !validReference(name);
            setInvalidToken(invalid);
            patch({auth: {kind: 'bearer', token: invalid ? '' : name}});
          }} />
        {(invalidToken || (!!auth.token && !validReference(auth.token))) && <span className={mcpCss.hintCls}>{tx('settings:mcp.token-error')}</span>}
      </label> : auth?.kind === 'oauth' && (!id ? <span className={mcpCss.hintCls}>{tx('settings:mcp.name-first')}</span> : client && target && url && validAuth(value, target.kind)
        ? <Connection id={id} client={client} target={target} url={url} grant={auth.grant} />
        : <span className={mcpCss.hintCls}>{tx('settings:mcp.secure')}</span>)}
  </div>;
}

type Props = { id: string; client: AppServerClient; target: SourceTarget; url: string; grant: string };

function Connection(props: Props) {
  const transport = useClientSelector(props.client, transportSelection, sameValue);
  return <Authorization key={JSON.stringify([props.id,props.target, props.url, props.grant, transport.generation, transport.authorityRevision])} {...props} />;
}

function Authorization({id,client, target, url, grant}: Props) {
  const tx = useTranslation();
  const [clientId, setClientId] = useState('');
  const [scopes, setScopes] = useState('');
  const [result, setResult] = useState<OauthResult>();
  const [authorized, setAuthorized] = useState<boolean>();
  const [busy, setBusy] = useState(false);
  const [advanced, setAdvanced] = useState(false);
  const previous = useRef<OauthResult | undefined>(undefined);
  const generation = useRef(0);
  const flow = useRef<string | undefined>(undefined);
  const call = async (action: OauthAction) => (await client.request({
    method: 'mcp/oauth', params: {id,target, url, grant, action},
  }, 'mcp_oauth')).result;
  const cancel = () => {
    generation.current++;
    if (flow.current) void call({kind: 'cancel', flow: flow.current}).catch(() => {});
    flow.current = undefined;
  };
  const initial = useReadSnapshot<OauthResult>((signal, publish) => {
    signal.addEventListener('abort', cancel, {once: true});
    void call({kind: 'status'}).then(publish, () => publish({kind: 'failed'}));
  }, [client, id, url, grant, target.kind, target.kind === 'workspace' ? target.directory : '']);
  const state = result ?? initial;
  const connected = authorized ?? (initial?.kind === 'connected');
  const run = async (action: OauthAction) => {
    const attempt = ++generation.current;
    setBusy(true);
    try {
      let next = await call(action);
      if (next.kind === 'login') {
        if (attempt !== generation.current) {
          await call({kind:'cancel', flow: next.flow});
          return;
        }
        const login = new URL(next.url);
        if (login.protocol !== 'https:' && !(login.protocol === 'http:' && login.hostname === '127.0.0.1' && target.kind === 'user')) throw new Error();
        previous.current = state;
        flow.current = next.flow;
        setResult(next);
        window.open(next.url, '_blank', 'noopener,noreferrer');
        next = await call({kind:'finish', flow:next.flow});
      }
      if (attempt === generation.current) {
        setResult(next);
        if (next.kind === 'connected') setAuthorized(true);
        if (next.kind === 'disconnected' || next.kind === 'revocation_unavailable') setAuthorized(false);
        if (next.kind === 'client_required') setAdvanced(true);
      }
    } catch {
      if (attempt === generation.current) setResult({kind:'failed'});
    } finally {
      if (attempt === generation.current) {
        flow.current = undefined;
        setBusy(false);
      }
    }
  };
  return <>
    <div className={mcpCss.toolFeedback}>
      {state?.kind === 'login' ? <>
        <a href={state.url} target="_blank" rel="noreferrer" className="text-link hover:underline">{tx('settings:mcp.open')}</a>
        <Button type="button" variant="ghost" size="sm" onClick={() => { cancel(); setBusy(false); setResult(previous.current); }}>{tx('settings:mcp.cancel-auth')}</Button>
      </> : <>
        <Button type="button" size="sm" variant="outline" disabled={busy || !state} onClick={() =>
          void run({kind:'begin', client_id:clientId.trim() || undefined, scopes:scopes.trim().split(/\s+/).filter(Boolean)})}>
          {tx(connected || state?.kind === 'expired' ? 'settings:mcp.again' : 'settings:mcp.connect')}
        </Button>
        {(connected || state?.kind === 'expired') && <Button type="button" variant="ghost" size="sm" disabled={busy}
          onClick={() => void run({kind:'disconnect'})}>{tx('settings:mcp.disconnect')}</Button>}
      </>}
      <span role="status" className={mcpCss.hintCls}>{state?.kind === 'login' ? tx('settings:mcp.waiting')
        : busy || !state ? tx('settings:mcp.checking') : tx(`settings:mcp.${state.kind}`)}</span>
    </div>
    {state?.kind === 'login' && <RemoteCallback onSubmit={redirect => call({kind:'redirect',flow:state.flow,redirect})} />}
    <details open={advanced} onToggle={event => setAdvanced(event.currentTarget.open)}>
      <summary className="w-fit cursor-pointer text-xs text-muted-foreground">{tx('settings:mcp.advanced')}</summary>
      <div className="grid gap-3 pt-2 sm:grid-cols-2">
        <label className={mcpCss.fieldLabel}>{tx('settings:mcp.client')}<Input disabled={busy} value={clientId} onChange={event => setClientId(event.target.value)} /></label>
        <label className={mcpCss.fieldLabel}>{tx('settings:mcp.scope')}<Input disabled={busy} value={scopes} onChange={event => setScopes(event.target.value)} /></label>
      </div>
    </details>
  </>;
}

function RemoteCallback({ onSubmit }: { onSubmit: (redirect: string) => Promise<OauthResult> }) {
  const tx = useTranslation();
  const field = useRef<HTMLInputElement>(null);
  const [error, setError] = useState(false);
  const submit = async () => {
    if (!field.current) return;
    const redirect = field.current.value.trim();
    field.current.value = '';
    setError(false);
    try {
      if ((await onSubmit(redirect)).kind !== 'received') setError(true);
    } catch { setError(true); }
  };
  return <details>
    <summary className="w-fit cursor-pointer text-xs text-muted-foreground">{tx('settings:mcp.remote')}</summary>
    <div className="grid gap-2 pt-2">
      <p className={mcpCss.hintCls}>{tx('settings:mcp.remote-help')}</p>
      <div className="flex items-center gap-2">
        <Input className="min-w-0 flex-1" ref={field} autoComplete="off" spellCheck={false} aria-label={tx('settings:mcp.redirect')} placeholder={tx('settings:mcp.redirect')}
          onKeyDown={event => { if (event.key === 'Enter') {event.preventDefault(); void submit();} }} />
        <Button type="button" size="sm" variant="outline" onClick={() => void submit()}>{tx('settings:mcp.finish')}</Button>
      </div>
      {error && <span role="alert" className={mcpCss.error}>{tx('settings:mcp.invalid_redirect')}</span>}
    </div>
  </details>;
}
