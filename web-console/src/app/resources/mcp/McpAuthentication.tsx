import { createContext, useContext, useRef, useState } from 'react';
import type { McpWrite, OauthAction, OauthResult, SourceTarget } from '../../../../../protocol/app-server/v110';
import { randomUuid } from '../../../../../protocol/app-server/random';
import { MoreHorizontalIcon } from 'lucide-react';
import { Menu } from '../../../presentation/primitives/Menu';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { SegmentedControl, SegmentedControlItem } from '@/components/ui/segmented-control';
import type { AppServerClient } from '../../../client/app-server';
import { sameValue, transportSelection, useClientSelector } from '../../../client/selectors';
import { useTranslation } from '../../../locale/react';
import { SourceContext } from '../../settings/source-context';
import { useReadSnapshot } from '../../useReadSnapshot';
import { authConflict, validAuth, validBearerToken, validReference } from './form-values';
import { mcpCss } from './mcpCss';

export const McpAuthClient = createContext<AppServerClient | undefined>(undefined);

export function McpAuthentication({ value, change }: {
  value: McpWrite;
  change: (next: McpWrite) => void;
}) {
  const tx = useTranslation();
  const target = useContext(SourceContext)?.target;
  const { auth, url } = value.definition;
  const stored = auth?.kind === 'stored_bearer';
  const current = stored ? 'bearer' : auth?.kind ?? 'none';
  const token = auth?.kind === 'bearer' ? auth.token : value.bearer_token ?? '';
  const saved = stored && value.bearer_token == null;
  const tokenError = token.startsWith('$') && !validReference(token) ? 'settings:mcp.token-error'
    : token && !validBearerToken(token) ? 'settings:mcp.invalid-token'
    : stored && url && !validAuth(value, target?.kind) ? 'settings:mcp.secure' : undefined;
  const setAuth = (next: McpWrite['definition']['auth'], bearer_token?: string) =>
    change({...value, bearer_token, definition: {...value.definition, auth: next}});
  return <div className={mcpCss.fieldLabel}>
    {tx('settings:mcp.auth')}
    <SegmentedControl role="group" aria-label={tx('settings:mcp.auth')}>
      {(['none', 'bearer', 'oauth'] as const).map(kind =>
        <SegmentedControlItem type="button" className="min-w-18 sm:min-w-24" key={kind} aria-pressed={current === kind}
          onClick={() => {
            if (current === kind) return;
            setAuth(kind === 'none' ? undefined : kind === 'bearer' ? {kind, token: ''} : {kind, grant: randomUuid()});
          }}>{tx(`settings:mcp.${kind}`)}</SegmentedControlItem>)}
    </SegmentedControl>
    {authConflict(value) ? <span role="alert" className={mcpCss.error}>{tx('settings:mcp.conflict')}</span>
      : current === 'bearer' ? <label className={mcpCss.fieldLabel}>{tx('settings:mcp.token')}
        <Input type={token.startsWith('$') ? 'text' : 'password'} spellCheck={false} autoComplete="new-password" autoCapitalize="none"
          value={token} placeholder={saved ? '••••••••' : tx('settings:mcp.token-example')}
          aria-invalid={!!tokenError}
          onChange={event => {
            const text = event.target.value.trim();
            if (!text || text.startsWith('$')) setAuth({kind: 'bearer', token: text});
            else setAuth({kind: 'stored_bearer', grant: stored && !saved ? auth.grant : randomUuid()}, text);
          }} />
        {tokenError && <span className={mcpCss.hintCls}>{tx(tokenError)}</span>}
      </label> : auth?.kind === 'oauth' && url && !validAuth(value, target?.kind) &&
        <span role="alert" className={mcpCss.error}>{tx('settings:mcp.secure')}</span>}
  </div>;
}

export function McpAccount({ id, saved, value }: { id: string; saved: McpWrite; value: McpWrite }) {
  const client = useContext(McpAuthClient);
  const target = useContext(SourceContext)?.target;
  const {auth, url} = saved.definition;
  const draft = value.definition;
  if (!client || !target || !url || auth?.kind !== 'oauth' || draft.auth?.kind !== 'oauth' ||
      draft.auth.grant !== auth.grant || draft.url !== url || !validAuth(value, target.kind)) return null;
  return <Connection id={id} client={client} target={target} url={url} grant={auth.grant} />;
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
  const [menu, setMenu] = useState(false);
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
  const requested = authorized === undefined && initial?.kind === 'insufficient_scope' ? initial.scopes : undefined;
  const connected = authorized ?? (initial?.kind === 'connected' || !!requested);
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
  const begin = () => void run({kind:'begin', client_id:clientId.trim() || undefined, scopes:[...new Set([...(requested ?? []), ...scopes.trim().split(/\s+/).filter(Boolean)])]});
  const needsClient = state?.kind === 'client_required';
  const pending = state?.kind === 'login';
  const hasAccount = connected || state?.kind === 'expired' || (authorized === undefined && initial?.kind === 'expired');
  const problem = state && !pending && state.kind !== 'connected' && state.kind !== 'disconnected';
  return <div className={mcpCss.fieldLabel}>
    <div className="flex min-h-8 flex-wrap items-center gap-2">
      <span className="mr-auto">{tx('settings:mcp.account')}</span>
      {pending ? <>
        <a href={state.url} target="_blank" rel="noreferrer" className="text-link hover:underline">{tx('settings:mcp.open')}</a>
        <Button type="button" variant="ghost" size="sm" onClick={() => { cancel(); setBusy(false); setResult(previous.current); }}>{tx('settings:mcp.cancel-auth')}</Button>
      </> : <>
        <span role="status" className={mcpCss.hintCls}>
          {busy || !state ? tx('settings:mcp.checking') : problem ? tx(`settings:mcp.${state.kind}`)
            : connected ? tx('settings:mcp.connected') : tx('settings:mcp.disconnected')}
        </span>
        {hasAccount ?
          <Menu open={menu} onClose={() => setMenu(false)} autoFocus
            items={[{id:'again', label:tx('settings:mcp.again'), disabled:needsClient && !clientId.trim()},
              {id:'disconnect', label:tx('settings:mcp.disconnect'), danger:true}]}
            onSelect={item => {
              setMenu(false);
              if (item === 'again') begin();
              if (item === 'disconnect') void run({kind:'disconnect'});
            }}
            anchor={<Button type="button" variant="ghost" size="icon-sm" disabled={busy} aria-label={tx('settings:mcp.account-actions')}
              aria-haspopup="menu" aria-expanded={menu} onClick={() => setMenu(open => !open)}><MoreHorizontalIcon className="size-4" aria-hidden="true" /></Button>} />
          : <Button type="button" size="sm" variant="outline" disabled={busy || !state || (needsClient && !clientId.trim())} onClick={begin}>
            {tx('settings:mcp.connect')}
          </Button>}
      </>}
    </div>
    {requested && !pending && <p className={mcpCss.hintCls}>
      {tx('settings:mcp.review-scopes')} <code className="break-all">{requested.join(' ')}</code>
    </p>}
    {pending && <RemoteCallback onSubmit={redirect => call({kind:'redirect',flow:state.flow,redirect})} />}
    {(!pending && (needsClient || state?.kind === 'denied' || !!requested)) && <div className="grid gap-3 sm:grid-cols-2">
      <label className={mcpCss.fieldLabel}>{tx('settings:mcp.client')}<Input disabled={busy} value={clientId} onChange={event => setClientId(event.target.value)} /></label>
      <label className={mcpCss.fieldLabel}>{tx('settings:mcp.scope')}<Input disabled={busy} value={scopes} onChange={event => setScopes(event.target.value)} /></label>
    </div>}
  </div>;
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
