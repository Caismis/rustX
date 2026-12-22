import type { Fleet, FleetAction } from '../../../protocol/app-server/v104';
import { Button } from '@/components/ui/button';
import { useTranslation } from '../locale/react';
import { fleetCss } from './fleetCss';

type Props = {
  source: string;
  fleet: Fleet;
  disabled: boolean;
  name: (membershipId: string) => string;
  /** Adds an edge directly; removal goes through the caller's split preview. */
  change: (action: Extract<FleetAction, { kind: 'set_edge' }>) => void;
};

export function FleetConnections({ source, fleet, disabled, name, change }: Props) {
  const tx = useTranslation();
  const { members, edges, fleet_id } = fleet;
  const incoming = edges.filter(edge => edge.target === source).map(edge => edge.source);
  return <div className="grid gap-4">
    <section className={fleetCss.section} aria-label={tx('sidebar:fleet.sendsToMember', { name: name(source) })}>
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
    </section>
    <section className={fleetCss.section} aria-label={tx('sidebar:fleet.receivesFrom')}>
      <h3 className={fleetCss.sectionTitle}>{tx('sidebar:fleet.receivesFrom')} ({incoming.length})</h3>
      <p className="m-0 text-[13px]">{incoming.map(name).join(', ') || tx('sidebar:fleet.absent')}</p>
    </section>
    <p className={fleetCss.hint}>{tx('sidebar:fleet.connectionsHint')}</p>
  </div>;
}
