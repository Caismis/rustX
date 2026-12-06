import { useEffect, useRef, useState, useSyncExternalStore } from 'react';
import type { CatalogRule } from '../../../../protocol/app-server/v87';
import type { AppServerClient } from '../../client/app-server';
import { RpcFailure } from '../../client/errors';
import { useTranslation } from '../../locale/react';
import { catalogCss } from '../../presentation/catalog/catalogCss';

interface Props {
  client: AppServerClient;
  session?: { id: string; cwd: string };
}
type Read = { owner: string; rules: CatalogRule[] } | { owner: string; failed: true; diagnostic?: string };

export function HooksPage({ client, session }: Props) {
  const tx = useTranslation();
  const transport = useSyncExternalStore(client.subscribe, client.getSnapshot);
  const [scope, setScope] = useState<'user' | 'workspace'>(session ? 'workspace' : 'user');
  const [refresh, setRefresh] = useState(0);
  const [read, setRead] = useState<Read>();
  const sessionId = session?.id;
  const directory = session?.cwd;
  const available = transport.connection === 'connected' && (scope === 'user' || !!sessionId && !!directory);
  const owner = JSON.stringify([transport.endpoint, transport.authorityRevision, transport.generation,
    available, scope, scope === 'workspace' ? [sessionId, directory] : undefined, refresh]);
  const active = useRef(owner);
  active.current = owner;
  useEffect(() => {
    if (!available) return;
    const abort = new AbortController();
    const current = () => !abort.signal.aborted && active.current === owner;
    const params = scope === 'user' ? { target: { kind: 'user' as const } }
      : { target: { kind: 'workspace' as const, directory: directory! }, execution_session: sessionId };
    void client.request({ method: 'hooks/list', params }, 'hook_catalog', undefined, current, abort.signal)
      .then(({ rules }) => { if (current()) setRead({ owner, rules }); },
        error => {
          if (current()) setRead({ owner, failed: true, diagnostic: error instanceof RpcFailure && error.error.data?.kind === 'invalid_params'
            ? error.error.message.slice(0, 512).replace(/[\u0000-\u001f\u007f]/g, ' ') : undefined });
        });
    return () => abort.abort();
  }, [client, scope, sessionId, directory, owner, available]);
  const data = read?.owner === owner ? read : undefined;
  return <section className={`primary-page ${catalogCss.surface}`} aria-label={tx('resources:hooks.title')} data-resource-module="hooks">
    <header className="flex items-center justify-between gap-4 px-6 py-4">
      <h1>{tx('resources:hooks.title')}</h1>
      <button type="button" className={catalogCss.chooser} onClick={() => setRefresh(value => value + 1)}>{tx('resources:hooks.refresh')}</button>
    </header>
    <div className={catalogCss.controls}>
      <div className={catalogCss.tabs} role="group" aria-label={tx('resources:scope.label')}>
        {(['user', 'workspace'] as const).map(value => <button type="button" key={value}
          className={scope === value ? `${catalogCss.tab} ${catalogCss.tabActive}` : catalogCss.tab}
          aria-pressed={scope === value} onClick={() => setScope(value)}>
          {tx(value === 'user' ? 'resources:hooks.user' : 'resources:scope.workspace')}
        </button>)}
      </div>
      {scope === 'workspace' && directory && <span title={directory} className="truncate">{directory}</span>}
    </div>
    {!available || data && 'failed' in data ? <div role="status" className={catalogCss.state}>
      <p>{tx('resources:hooks.unavailable')}</p>
      {data && 'failed' in data && data.diagnostic && <p className="break-words">{data.diagnostic}</p>}
    </div>
      : !data ? <p role="status" className={catalogCss.state}>{tx('resources:loading')}</p>
      : data.rules.length === 0 ? <p role="status" className={catalogCss.state}>{tx('resources:hooks.empty')}</p>
      : <div className="overflow-auto px-6"><table className="w-full text-left"><thead><tr>
        {(['id', 'phase', 'handler', 'tool', 'source', 'status'] as const).map(column =>
          <th scope="col" key={column} className="px-2 py-3">{tx(`resources:hooks.${column}`)}</th>)}
      </tr></thead><tbody>{data.rules.map(rule => <tr key={rule.id} className="border-t">
        <th scope="row" className="px-2 py-3">{rule.id}</th><td>{rule.phase}</td><td>{rule.handler}</td>
        <td>{rule.tool_id ?? '—'}</td><td className="px-2 py-3">
          <span className="block">{tx(rule.source === 'user' ? 'resources:hooks.user' : 'resources:scope.workspace')}</span>
          <span className="block max-w-64 truncate text-xs" title={rule.source_file} aria-label={rule.source_file}>
            {rule.source_file.split(/[\\/]/).pop()}
          </span>
        </td>
        <td>{tx(`resources:hooks.${rule.status}`)}</td>
      </tr>)}</tbody></table></div>}
  </section>;
}
