import { useId, useState, useSyncExternalStore } from 'react';
import { ChevronRightIcon } from 'lucide-react';
import { displayText } from '../../locale/translation';
import { useTranslation } from '../../locale/react';
import type { ConnectionController } from '../../connection/controller';
import type { AppServerClient } from '../../client/app-server';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { EnumSelect } from '../../presentation/primitives/EnumSelect';
import { StateDot } from '../../presentation/primitives/StateDot';
import { SettingsGroup, SettingsRow } from '../../presentation/settings/SettingsPageShell';
import { SettingsNotice } from './SettingsFeedback';

export function ConnectionSettings({ connection, client }: { connection: ConnectionController; client: AppServerClient }) {
  const tx = useTranslation();
  const selection = useSyncExternalStore(connection.subscribe, connection.getSnapshot);
  const transport = useSyncExternalStore(client.subscribe, client.getSnapshot);
  const failure = selection.error || transport.error;
  const technical = typeof failure === 'string' && failure.startsWith('WebSocket') ? failure : undefined;
  const [endpoint, setEndpoint] = useState('');
  const [token, setToken] = useState('');
  const modeId = useId();
  const endpointId = useId();
  const tokenId = useId();

  const statusText = transport.connection === 'connected'
    ? tx('settings:connection-settings.connected')
    : selection.busy
      ? tx('settings:connection-settings.connecting')
      : tx('settings:connection-settings.disconnected');
  const dotState = transport.connection === 'connected' ? 'done' : selection.busy ? 'ongoing' : 'idle';
  const hasDiagnostics = !!transport.detached?.length
    || (['disconnected', 'stale', 'error'].includes(transport.connection)
      && Object.values(transport.views).some(view => view.deleting || view.error || view.modelMutation || view.cancellation))
    || !!transport.uncertain.filter(item => !item.interactionKey).length;

  return (
    <section className="flex flex-col gap-6 min-w-0" aria-label={tx('settings:connection-settings.connection-settings')}>
      <SettingsGroup>
        <SettingsRow
          label={tx('settings:connection-settings.connection')}
          description={selection.mode !== selection.selectedMode
            ? `${tx('settings:connection-settings.active-mode')} ${selection.mode === 'local' ? tx('settings:connection-settings.local-managed-connection') : tx('settings:connection-settings.remote-app-server')}`
            : undefined}
          control={
            <Badge
              variant={transport.connection === 'connected' ? 'success' : 'outline'}
              size="lg"
              className="gap-1.5 rounded-full"
              data-connection={transport.connection}
            >
              <StateDot state={dotState} size={8} />
              <span className="connection-status">{statusText}</span>
            </Badge>
          }
        />
        <SettingsRow
          vertical
          label={<label htmlFor={modeId} className="inline text-inherit font-medium cursor-pointer">{tx('settings:connection-settings.mode')}</label>}
        >
          <EnumSelect
            id={modeId}
            label={tx('settings:connection-settings.connection-mode')}
            value={selection.selectedMode}
            onChange={value => { setToken(''); void connection.select(value); }}
            options={[
              { value: 'local', label: tx('settings:connection-settings.local-managed-connection') },
              { value: 'remote', label: tx('settings:connection-settings.remote-app-server') },
            ]}
          />
        </SettingsRow>
        {selection.selectedMode === 'remote' ? (
          <>
            <SettingsRow
              vertical
              label={<label htmlFor={endpointId} className="inline text-inherit font-medium cursor-pointer">{tx('settings:connection-settings.websocket-endpoint')}</label>}
            >
              <Input
                id={endpointId}
                aria-label={tx('settings:connection-settings.websocket-endpoint')}
                value={endpoint}
                onChange={event => setEndpoint(event.target.value)}
              />
            </SettingsRow>
            <SettingsRow
              vertical
              label={<label htmlFor={tokenId} className="inline text-inherit font-medium cursor-pointer">{tx('settings:connection-settings.transport-token')}</label>}
            >
              <Input
                id={tokenId}
                type="password"
                autoComplete="off"
                aria-label={tx('settings:connection-settings.transport-token')}
                value={token}
                onChange={event => setToken(event.target.value)}
              />
            </SettingsRow>
          </>
        ) : (
          <SettingsRow description={tx('settings:connection-settings.the-launcher-supplies-this-connection-automatically')} />
        )}
        <div className="flex flex-wrap items-center gap-2 py-3">
          {selection.selectedMode === 'remote' && (
            <Button variant="default" size="sm" disabled={selection.busy} onClick={() => void connection.connectRemote(endpoint, token)}>
              {tx('settings:connection-settings.connect')}
            </Button>
          )}
          <Button variant="outline" size="sm" disabled={selection.busy} onClick={() => void connection.reconnect()}>
            {tx('settings:connection-settings.reconnect')}
          </Button>
          <Button variant="destructive-outline" size="sm" onClick={() => void connection.disconnect()}>
            {tx('settings:connection-settings.disconnect')}
          </Button>
        </div>
      </SettingsGroup>

      <SettingsNotice text={technical ? tx(selection.mode === 'local' ? 'settings:connection.local-unavailable' : 'settings:connection.failed') : displayText(tx, failure || '')} />
      {technical && <details className="text-xs text-muted-foreground"><summary>{tx('settings:connection.details')}</summary>{technical}</details>}

      {hasDiagnostics && (
        <SettingsGroup>
          <div className="flex flex-col divide-y divide-border/70">
            {!!transport.detached?.length && (
              <details className="group py-2">
                <summary className="flex w-full items-center gap-2 py-1.5 text-left text-sm font-medium text-foreground cursor-pointer list-none [&::-webkit-details-marker]:hidden outline-none rounded-md focus-visible:ring-2 focus-visible:ring-ring">
                  <ChevronRightIcon className="size-4 text-muted-foreground transition-transform group-open:rotate-90" aria-hidden="true" />
                  <span>{tx('settings:connection-settings.detached-authority-diagnostics')}</span>
                </summary>
                <div className="pt-2 pb-1 flex flex-col gap-3 text-[13px] text-muted-foreground">
                  <p className="m-0">{tx('settings:connection-settings.historical-evidence-only-these-operations-are-never-replayed-and')}</p>
                  {transport.detached.map((evidence, index) => (
                    <section key={index} className="flex flex-col gap-1.5 rounded-lg border border-border bg-card p-3 text-foreground">
                      <h3 className="m-0 text-[13px] font-medium">{tx('settings:connection.previous-connection', { number: index + 1 })}</h3>
                      {evidence.sessions.filter(row => !row.deletion).map(row => (
                        <p key={row.id} className="m-0 text-xs text-muted-foreground">{tx('settings:connection.review-conversation', { id: row.id })}{row.error && `: ${displayText(tx, row.error)}`}</p>
                      ))}
                      {evidence.sessions.filter(row => row.deletion).map(row => (
                        <p key={row.id} className="m-0 text-xs text-muted-foreground">{row.id}: {tx(row.deletion === 'uncertain' ? 'settings:connection-settings.deletion-uncertain' : row.deletion === 'committed_cleanup_pending' ? 'settings:connection-settings.deletion-cleanup' : 'settings:connection-settings.deletion-durability')}</p>
                      ))}
                      {!!evidence.operations.length && <p className="m-0 text-xs text-muted-foreground">{tx('settings:connection.pending-count', { count: evidence.operations.length })}</p>}
                      <div className="pt-1">
                        <Button size="sm" variant="outline" onClick={() => client.acknowledgeDetached(index)}>
                          {tx('settings:connection-settings.i-have-reviewed-this-historical-evidence')}
                        </Button>
                      </div>
                    </section>
                  ))}
                </div>
              </details>
            )}
            {['disconnected', 'stale', 'error'].includes(transport.connection) && Object.values(transport.views).some(view => view.deleting || view.error || view.modelMutation || view.cancellation) && (
              <details className="group py-2">
                <summary className="flex w-full items-center gap-2 py-1.5 text-left text-sm font-medium text-foreground cursor-pointer list-none [&::-webkit-details-marker]:hidden outline-none rounded-md focus-visible:ring-2 focus-visible:ring-ring">
                  <ChevronRightIcon className="size-4 text-muted-foreground transition-transform group-open:rotate-90" aria-hidden="true" />
                  <span>{tx('settings:connection-settings.current-evidence')}</span>
                </summary>
                <div className="pt-2 pb-1 flex flex-col gap-3 text-[13px] text-muted-foreground">
                  <p className="m-0">{tx('settings:connection-settings.historical-evidence-only-these-operations-are-never-replayed-and')}</p>
                  {Object.values(transport.views).filter(view => view.deleting || view.error || view.modelMutation || view.cancellation).map(view => (
                    <section key={view.id} className="flex flex-col gap-1.5 rounded-lg border border-border bg-card p-3 text-foreground">
                      <p className="m-0 text-[13px] font-medium">{tx('settings:connection.review-conversation', { id: view.id })}</p>
                      {view.error && <p className="m-0 text-xs text-muted-foreground">{displayText(tx, view.error)}</p>}
                      {view.deleting && <p className="m-0 text-xs text-muted-foreground">{tx(!view.deletionCommitted ? 'settings:connection-settings.deletion-uncertain' : view.deletionCommitted === 'committed_cleanup_pending' ? 'settings:connection-settings.deletion-cleanup' : 'settings:connection-settings.deletion-durability')}</p>}
                      {view.modelMutation && <p className="m-0 text-xs text-muted-foreground">{tx('settings:connection.review-model-change')}</p>}
                      {view.cancellation && <p className="m-0 text-xs text-muted-foreground">{tx('settings:connection.review-cancellation')}</p>}
                      <div className="pt-1">
                        <Button size="sm" variant="outline" onClick={() => client.acknowledgeSessionDiagnostic(view.id)}>
                          {tx('settings:connection-settings.i-have-reviewed-this-historical-evidence')}
                        </Button>
                      </div>
                    </section>
                  ))}
                </div>
              </details>
            )}
            {!!transport.uncertain.filter(item => !item.interactionKey).length && (
              <details className="group py-2">
                <summary className="flex w-full items-center gap-2 py-1.5 text-left text-sm font-medium text-foreground cursor-pointer list-none [&::-webkit-details-marker]:hidden outline-none rounded-md focus-visible:ring-2 focus-visible:ring-ring">
                  <ChevronRightIcon className="size-4 text-muted-foreground transition-transform group-open:rotate-90" aria-hidden="true" />
                  <span>{tx('settings:connection-settings.review-uncertain-operations')}</span>
                </summary>
                <div className="pt-2 pb-1 flex flex-col gap-3 text-[13px] text-muted-foreground">
                  <p className="m-0">{tx('settings:connection-settings.verify-the-affected-work-before-acknowledging')}</p>
                  {transport.uncertain.filter(item => !item.interactionKey).map((item, index) => (
                    <div key={item.id} className="flex flex-col gap-1.5 rounded-lg border border-border bg-card p-3 text-foreground">
                      <p className="m-0 text-[13px] font-medium">{item.sessionId ? tx('settings:connection.review-conversation', { id: item.sessionId }) : tx('settings:connection.pending-operation', { number: index + 1 })}</p>
                      {item.diagnostic && <p className="m-0 text-xs text-muted-foreground">{displayText(tx, item.diagnostic)}</p>}
                      <div className="pt-1">
                        <Button size="sm" variant="outline" onClick={() => client.acknowledgeDiagnostic(item.id)}>
                          {tx('settings:connection-settings.i-have-verified-the-affected-work')}
                        </Button>
                      </div>
                    </div>
                  ))}
                </div>
              </details>
            )}
          </div>
        </SettingsGroup>
      )}
    </section>
  );
}
