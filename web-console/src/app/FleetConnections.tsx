import { useId, useState } from 'react';
import type { Fleet, FleetAction } from '../../../protocol/app-server/v101';
import { Button } from '@/components/ui/button';
import { useTranslation } from '../locale/react';
import { fleetCss } from './fleetCss';

type Member = Fleet['members'][number];
type Props = {
  fleet: Fleet;
  disabled: boolean;
  name: (membershipId: string) => string;
  /** Adds an edge directly; removal goes through the caller's split preview. */
  change: (action: Extract<FleetAction, { kind: 'set_edge' }>) => void;
};

const width = 640, height = 380, nodeWidth = 136, nodeHeight = 40;

function layout(members: readonly Member[]) {
  const radius = { x: members.length > 2 ? 230 : 180, y: members.length > 2 ? 135 : 0 };
  return new Map(members.map((member, index) => {
    const angle = -Math.PI / 2 + (2 * Math.PI * index) / members.length + (members.length === 2 ? Math.PI / 2 : 0);
    return [member.membership_id, { x: width / 2 + radius.x * Math.cos(angle), y: height / 2 + radius.y * Math.sin(angle) }];
  }));
}

/** Point where the segment from a node centre towards `to` leaves its box. */
function boundary(from: { x: number; y: number }, to: { x: number; y: number }, gap = 6) {
  const dx = to.x - from.x, dy = to.y - from.y;
  const scale = Math.min((nodeWidth / 2 + gap) / Math.abs(dx || 1e-9), (nodeHeight / 2 + gap) / Math.abs(dy || 1e-9));
  return { x: from.x + dx * scale, y: from.y + dy * scale };
}

function clip(text: string) {
  return text.length > 17 ? `${text.slice(0, 16)}…` : text;
}

function Graph({ fleet, selected, name }: Pick<Props, 'fleet' | 'name'> & { selected?: string }) {
  const tx = useTranslation();
  const marker = useId();
  const points = layout(fleet.members);
  const has = (source: string, target: string) => fleet.edges.some(edge => edge.source === source && edge.target === target);
  const pairs = fleet.edges.filter(({ source, target }) => !(has(target, source) && target < source));
  return <svg viewBox={`0 0 ${width} ${height}`} className={fleetCss.graph} role="img"
    aria-label={tx('sidebar:fleet.graph', { members: fleet.members.length, edges: fleet.edges.length })}>
    <defs>
      {(['muted', 'active'] as const).map(kind => <marker key={kind} id={`${marker}-${kind}`} viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse">
        <path d="M0 0 10 5 0 10z" className={kind === 'active' ? 'fill-primary' : 'fill-muted-foreground'}/>
      </marker>)}
    </defs>
    {pairs.map(({ source, target }) => {
      const from = points.get(source), to = points.get(target);
      if (!from || !to) return null;
      const start = boundary(from, to), end = boundary(to, from);
      const active = selected === source || selected === target;
      const kind = active ? 'active' : 'muted';
      return <line key={`${source}:${target}`} x1={start.x} y1={start.y} x2={end.x} y2={end.y} strokeWidth={active ? 2 : 1.5}
        className={active ? 'stroke-primary' : 'stroke-muted-foreground/50'}
        markerEnd={`url(#${marker}-${kind})`} markerStart={has(target, source) ? `url(#${marker}-${kind})` : undefined}/>;
    })}
    {fleet.members.map(member => {
      const point = points.get(member.membership_id)!;
      const active = selected === member.membership_id;
      const connected = fleet.edges.some(edge => edge.source === member.membership_id || edge.target === member.membership_id);
      return <g key={member.membership_id} transform={`translate(${point.x - nodeWidth / 2} ${point.y - nodeHeight / 2})`}>
        <rect width={nodeWidth} height={nodeHeight} rx={10} strokeWidth={active ? 2 : 1}
          strokeDasharray={connected ? undefined : '4 3'} className={active ? 'fill-primary/8 stroke-primary' : 'fill-card stroke-border'}/>
        <text x={nodeWidth / 2} y={nodeHeight / 2} dominantBaseline="central" textAnchor="middle"
          className={`text-[13px] ${active ? 'fill-primary font-semibold' : 'fill-foreground font-medium'}`}>{clip(name(member.membership_id))}</text>
      </g>;
    })}
  </svg>;
}

export function FleetConnections({ fleet, disabled, name, change }: Props) {
  const tx = useTranslation();
  const { members, edges, fleet_id } = fleet;
  const [picked, pick] = useState<string>();
  const source = members.find(member => member.membership_id === picked)?.membership_id ?? members[0]?.membership_id;
  if (members.length < 2) return <div className={fleetCss.scroll}><p className={fleetCss.hint}>{tx('sidebar:fleet.needsPeers')}</p></div>;
  const incoming = edges.filter(edge => edge.target === source).map(edge => edge.source);
  return <div className={fleetCss.scroll}>
    <div className={fleetCss.split}>
      <div className="grid content-start gap-3">
        <Graph fleet={fleet} selected={source} name={name}/>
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
