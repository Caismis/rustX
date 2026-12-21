import { useState } from 'react';
import type { Fleet, FleetAction } from '../../../protocol/app-server/v101';
import { Button } from '@/components/ui/button';
import { useTranslation } from '../locale/react';
import { fleetCss } from './fleetCss';
import type { FleetCards } from './FleetCard';
import type { AppServerClient } from '../client/app-server';
import { FleetGraph } from './FleetGraph';

type Props = {
  client: AppServerClient;
  cards: FleetCards;
  fleet: Fleet;
  disabled: boolean;
  name: (membershipId: string) => string;
  /** Adds an edge directly; removal goes through the caller's split preview. */
  change: (action: Extract<FleetAction, { kind: 'set_edge' }>) => void;
};

export function FleetConnections({ client, cards, fleet, disabled, name, change }: Props) {
  const tx = useTranslation();
  const { members, edges, fleet_id } = fleet;
  const [picked, pick] = useState<string>();
  const source = members.find(member => member.membership_id === picked)?.membership_id ?? members[0]?.membership_id;
  if (members.length < 2) return <div className={fleetCss.scroll}><p className={fleetCss.hint}>{tx('sidebar:fleet.needsPeers')}</p></div>;
  const incoming = edges.filter(edge => edge.target === source).map(edge => edge.source);
  return <div className={fleetCss.scroll}>
    <div className={fleetCss.split}>
      <div className="grid content-start gap-3">
        <FleetGraph client={client} cards={cards} pick={pick} fleet={fleet} selected={source} name={name}/>
        <p className={fleetCss.hint}>{tx('sidebar:fleet.connectionsHint')}</p>
      </div>
      <div className="grid content-start gap-5">
        <section className={fleetCss.section} aria-label={tx('sidebar:fleet.selectMember')}>
          <h3 className={fleetCss.sectionTitle}>{tx('sidebar:fleet.selectMember')}</h3>
          <ul className={fleetCss.pickList}>{members.map(member => <li key={member.membership_id}>
            <Button size="sm" variant={member.membership_id === source ? 'secondary' : 'ghost'} aria-pressed={member.membership_id === source}
              onClick={() => pick(member.membership_id)}>{name(member.membership_id)}</Button>
          </li>)}</ul>
        </section>
        {source && <section className={fleetCss.section} aria-label={tx('sidebar:fleet.sendsToMember', { name: name(source) })}>
          <h3 className={fleetCss.sectionTitle}>{tx('sidebar:fleet.sendsTo')} ({edges.filter(edge => edge.source === source).length})</h3>
          <ul className={fleetCss.rows}>{members.filter(member => member.membership_id !== source).map(({ membership_id: target, session_id }) => {
            const enabled = edges.some(edge => edge.source === source && edge.target === target);
            return <li key={target} className={fleetCss.row}>
              <span className="min-w-0 flex-1">
                <span className="block truncate">{name(target)}</span>
                <code className="block truncate text-xs text-muted-foreground">{session_id}</code>
              </span>
              <Button size="sm" variant={enabled ? 'ghost' : 'outline'} disabled={disabled}
                onClick={() => change({ kind: 'set_edge', fleet_id, source, target, enabled: !enabled, expected_revision: fleet.revision })}>
                {enabled ? tx('sidebar:fleet.drop') : tx('sidebar:fleet.add')}
              </Button>
            </li>;
          })}</ul>
        </section>}
        <section className={fleetCss.section} aria-label={tx('sidebar:fleet.receivesFrom')}>
          <h3 className={fleetCss.sectionTitle}>{tx('sidebar:fleet.receivesFrom')} ({incoming.length})</h3>
          <p className="m-0 text-[13px]">{incoming.map(name).join(', ') || tx('sidebar:fleet.absent')}</p>
        </section>
      </div>
    </div>
  </div>;
}
