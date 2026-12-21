import { useState, type ReactNode } from 'react';
import type { AgentCard, Fleet, FleetCardResult } from '../../../protocol/app-server/v101';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Spinner } from '@/components/ui/spinner';
import { Textarea } from '@/components/ui/textarea';
import { actionError } from '../bindings/action-error';
import type { AppServerClient } from '../client/app-server';
import { useTranslation } from '../locale/react';
import { catalogCss } from '../presentation/catalog/catalogCss';
import { useReadSnapshot } from './useReadSnapshot';

type Props = {client: AppServerClient; fleet: Fleet; refresh: number};

export function FleetRoster({client, fleet, refresh, children}: Props & {
  children: (member: Fleet['members'][number], card?: AgentCard) => ReactNode;
}) {
  const {fleet_id, members} = fleet;
  const cards = useReadSnapshot<Map<string, AgentCard> | {error: string}>((signal, publish) => {
    async function read() {
      const roster = new Map<string, AgentCard>();
      let after: string | null = null;
      do {
        const response: {result: FleetCardResult} = await client.request({method:'fleet/card', params:{fleet_id, request:{kind:'list', after, limit:100}}}, 'fleet_card', undefined, () => !signal.aborted, signal);
        for (const card of response.result.peers) roster.set(card.membership_id, card);
        after = response.result.next ?? null;
      } while (after && !signal.aborted);
      publish(roster);
    }
    void read().catch(cause => publish({error: actionError(cause)}));
  }, [client, fleet_id], !!members.length && !fleet.closing, `${refresh}:${fleet.revision}`);
  return <>
    {cards && 'error' in cards && <p role="alert">{cards.error}</p>}
    <ul className={catalogCss.list}>{members.map(member => children(member, cards instanceof Map ? cards.get(member.membership_id) : undefined))}</ul>
  </>;
}

export function FleetCard({client, fleet, refresh, member, disabled, changed, openSession}: Props & {
  member: Fleet['members'][number]; disabled: boolean; changed: () => void; openSession: (id: string) => void;
}) {
  const tx = useTranslation();
  const {fleet_id} = fleet;
  const {membership_id, session_id} = member;
  const [open, expand] = useState(false);
  const [draft, edit] = useState<{name?: string; duties?: string; supplemental?: string}>({});
  const [busy, saving] = useState(false);
  const [error, fail] = useState('');
  const card = useReadSnapshot<AgentCard | {error: string}>((signal, publish) => {
    void client.request({method:'fleet/card', params:{fleet_id, request:{kind:'describe', membership_id}}}, 'fleet_card', undefined, () => !signal.aborted, signal)
      .then(({result}) => publish(result.peers[0] ?? {error: tx('sidebar:fleet.unavailable')}), cause => publish({error: actionError(cause)}));
  }, [client, fleet_id, membership_id, refresh], open);
  async function save() {
    saving(true);
    fail('');
    try {
      await client.request({method:'fleet/card', params:{fleet_id, request:{kind:'update', membership_id, ...draft}}}, 'fleet_card');
      edit({});
      changed();
    } catch (cause) { fail(actionError(cause)); }
    finally { saving(false); }
  }
  const unavailable = tx('sidebar:fleet.unavailable');
  const absent = tx('sidebar:fleet.absent');
  return <div className="grid gap-2">
    <Button variant="outline" className="justify-self-start" aria-expanded={open} onClick={() => expand(!open)}>{tx('sidebar:fleet.card')}</Button>
    {open && (!card ? <Spinner aria-label={tx('sidebar:fleet.card')}/> : 'error' in card ? <p role="alert">{card.error}</p> : <>
      <div className={catalogCss.controlsLeft}>
        <Button variant="outline" onClick={() => openSession(session_id)}>{tx('sidebar:fleet.openSession')}</Button>
        <span>{tx('sidebar:fleet.member')} · <code>{membership_id}</code></span>
      </div>
      <p>{card.can_send ? tx('sidebar:fleet.sendAllowed') : tx('sidebar:fleet.sendDenied')} · {card.can_receive ? tx('sidebar:fleet.receiveAllowed') : tx('sidebar:fleet.receiveDenied')}</p>
      <h4 className="font-semibold">{tx('sidebar:fleet.effective')}</h4>
      {!card.effective ? <p>{unavailable}</p> : <>
        {card.effective.description && <p>{card.effective.description}</p>}
        <p>{tx('sidebar:fleet.model')} · {card.effective.model ?? unavailable}</p>
        <p>{tx('sidebar:fleet.reasoning')} · {card.effective.reasoning_level ?? (card.effective.model ? absent : unavailable)}</p>
        <p>{tx('sidebar:fleet.mode')} · {tx(`settings:permission.${card.effective.mode === 'full_access' ? 'full-access' : card.effective.mode}`)}</p>
        {(['skills','workflows'] as const).map(field => {
          const entries = card.effective?.[field];
          return <div key={field}>{tx(`sidebar:fleet.${field}`)} · {!entries ? unavailable : !entries.length ? absent : entries.length}
            <ul>{entries?.map(item => <li key={item.name}><code>{item.name}</code> · {item.description}</li>)}</ul>
          </div>;
        })}
      </>}
      <form className="grid max-w-xl gap-2" onSubmit={event => { event.preventDefault(); void save(); }}>
        <label>{tx('sidebar:fleet.cardName')}<Input disabled={disabled || busy} value={draft.name ?? card.name} onChange={event => edit({...draft, name: event.target.value})}/></label>
        <h4 className="font-semibold">{tx('sidebar:fleet.claims')}</h4>
        {(['duties','supplemental'] as const).map(field => <label key={field}>{tx(`sidebar:fleet.${field}`)}<Textarea disabled={disabled || busy} value={draft[field] ?? card.claims[field] ?? ''} onChange={event => edit({...draft, [field]: event.target.value})}/></label>)}
        {error && <p role="alert">{error}</p>}
        <Button type="submit" className="justify-self-start" disabled={disabled || busy || !Object.keys(draft).length}>{tx('sidebar:fleet.saveCard')}</Button>
      </form>
    </>)}
  </div>;
}
