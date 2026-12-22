import { useId, useMemo, useState } from 'react';
import type { PluginInventoryEntry, PluginPin, PluginRef, PluginSection, SessionPluginOverride } from '../../../../../protocol/app-server/v103';
import type { AppServerClient } from '../../../client/app-server';
import { useTranslation } from '../../../locale/react';
import { Button } from '@/components/ui/button';
import { PluginFacts } from './PluginDetail';
import { pluginList, usePluginCatalog, usePluginConnection } from './usePluginCatalog';

const sessionPluginInput = 'min-w-0 w-full rounded-md border border-[var(--border)] bg-card text-[var(--foreground)] px-2 py-1 focus-visible:outline-2 focus-visible:outline-[var(--ring)]';

const referenceSection: readonly PluginSection[] = ['references'];
const referenceKey = (ref: PluginPin) => JSON.stringify([ref.source.scope, ref.source.authority, ref.source.binding,
  ref.name, ref.release.kind === 'version' ? ref.release.version : null]);

export function SessionPlugins({ client, sessionId }: { client: AppServerClient; sessionId: string }) {
  const { state } = usePluginConnection(client);
  return <SessionChoices key={`${state.authorityRevision}:${sessionId}`} client={client} sessionId={sessionId}
    observation={state.configuration?.[sessionId]?.version ?? state.configurationObservation?.[sessionId]?.version} />;
}

function SessionChoices({ client, sessionId, observation }: { client: AppServerClient; sessionId: string; observation?: string }) {
  const tx = useTranslation();
  const title = useId();
  const [binding, setBinding] = useState<string>();
  const [saved, setSaved] = useState(false);
  const read = useMemo(() => pluginList(client, { kind: 'session', session_id: sessionId }), [client, sessionId]);
  const catalog = usePluginCatalog(client, read, binding, referenceSection, observation);
  const items = catalog.page?.data.flatMap(row => row.kind === 'entry' ? [row.item] : []) ?? [];
  if (!items.length && !catalog.error && catalog.page?.authority !== 'unavailable') return null;
  const session = catalog.page?.session;
  const revision = session?.session_id === sessionId ? session.settings_revision : undefined;
  const unit = session?.capability_unit;
  const references = catalog.details?.flatMap(item => item.kind === 'reference' ? [item.item] : []);
  return <section className="sp-section border-t border-[var(--border)] px-[6px] py-2 grid gap-2 min-w-0 wrap-anywhere"
    aria-labelledby={title} data-session-panel-section="plugins">
    <h2 id={title} className="m-0 [font:var(--type-xxs-12)] font-medium">{tx('resources:plugins.session-title')}</h2>
    <div className="sp-body"><div data-slot="" className="grid gap-2">
      {!catalog.connected && <p className="m-0" role="status">{tx('resources:plugins.disconnected')}</p>}
      {catalog.stale && (!catalog.connected || catalog.readError || catalog.page?.authority === 'last_observed')
        && <p className="m-0" role="status">{tx('resources:plugins.last-observed')}</p>}
      {catalog.page?.authority === 'unavailable' && <p className="m-0" role="status">{tx('resources:scope.unavailable')}</p>}
      {catalog.error && <p className="m-0" role="alert">{catalog.uncertain && <>{tx('resources:plugins.write-failed')}{' '}</>}{catalog.error}</p>}
      {saved && !catalog.error && <p className="m-0" role="status">{tx('resources:plugins.session-saved')}</p>}
      {(unit?.status === 'failed' || unit?.status === 'uncertain') && !catalog.stale && <p className="m-0" role="alert">{unit.diagnostic}</p>}
      {items.map(entry => <article key={entry.binding} className="grid gap-1 min-w-0">
        <button type="button" className="text-start font-medium rounded-md min-h-7 focus-visible:outline-2"
          aria-expanded={binding === entry.binding} onClick={() => { setSaved(false); setBinding(binding === entry.binding ? undefined : entry.binding); }}>
          {entry.metadata?.name ?? entry.binding}
        </button>
        <PluginFacts entry={entry} scope="session" />
        {entry.local_override?.kind === 'bind' && <p className="m-0">{tx('resources:plugins.session-selected')}</p>}
        <p className="m-0">{tx(catalog.stale || !entry.application ? 'resources:plugins.session-unknown' :
          entry.application.applied_to_session === true ? 'resources:plugins.session-applied' :
            entry.application.state === 'applied' ? 'resources:plugins.session-unknown' :
              entry.application.state === 'saved' ? 'resources:plugins.application-saved' : `resources:plugins.session-${entry.application.state}`)}</p>
        {binding === entry.binding && <SessionChoice entry={entry} refs={references} enabled={catalog.editable && revision !== undefined && !!references}
          save={value => {
            if (revision === undefined) return;
            setSaved(false);
            void catalog.run(current => client.request({ method: 'session/inputsWrite', params: {
              session_id: sessionId, expected_revision: revision, plugin_edit: { binding: entry.binding, value },
            } }, 'session_inputs_written', undefined, current), () => setSaved(true));
          }} />}
      </article>)}
      <Button size="sm" variant="outline" disabled={!catalog.connected || catalog.busy} onClick={() => { setSaved(false); catalog.refresh(); }}>{tx('resources:plugins.session-reload')}</Button>
    </div></div>
  </section>;
}

function SessionChoice({ entry, refs, enabled, save }: {
  entry: PluginInventoryEntry; refs?: PluginRef[]; enabled: boolean; save: (value: SessionPluginOverride | null) => void;
}) {
  const tx = useTranslation();
  const authored = entry.local_override?.kind === 'bind' ? referenceKey(entry.local_override.reference) : entry.local_override?.kind ?? 'inherit';
  const [draft, setDraft] = useState<string>();
  const choice = draft ?? authored;
  const ref = refs?.find(ref => referenceKey(ref) === choice);
  const missing = authored !== 'inherit' && authored !== 'disabled' && !refs?.some(ref => referenceKey(ref) === authored);
  return <form className="grid gap-2" onSubmit={event => {
    event.preventDefault();
    if (enabled && choice !== authored && (ref || choice === 'inherit' || choice === 'disabled')) {
      save(ref ? { kind: 'bind', reference: { source: ref.source, name: ref.name, release: ref.release } }
        : choice === 'disabled' ? { kind: 'disabled' } : null);
    }
  }}>
    <label className="grid gap-1">{tx('resources:plugins.session-choose', { p0: entry.binding })}
      <select className={sessionPluginInput} value={choice} disabled={!enabled} onChange={event => setDraft(event.target.value)}>
        <option value="inherit">{tx('resources:plugins.session-inherit')}</option>
        <option value="disabled">{tx('resources:plugins.session-disable')}</option>
        {missing && <option value={authored} disabled>{tx('resources:plugins.session-missing')}</option>}
        {refs?.map(ref => <option value={referenceKey(ref)} key={referenceKey(ref)}>{tx('resources:plugins.session-bind', {
          p0: tx(`resources:plugins.origin-${ref.source.scope}`), p1: ref.release.kind === 'version' ? ref.release.version : tx('resources:plugins.unversioned'),
        })}</option>)}
      </select>
    </label>
    {ref && <p className="m-0 text-xs text-muted-foreground">{tx('resources:plugins.session-hooks')}</p>}
    <Button size="sm" type="submit" variant="outline" disabled={!enabled || choice === authored || (!ref && choice !== 'inherit' && choice !== 'disabled')}>{tx('resources:plugins.session-save')}</Button>
  </form>;
}
