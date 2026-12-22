import '@xyflow/react/dist/base.css';
import { Background, BackgroundVariant, Handle, MarkerType, Panel, Position, ReactFlow, useReactFlow, type Node, type NodeProps } from '@xyflow/react';
import { MaximizeIcon, MinusIcon, PlusIcon } from 'lucide-react';
import type { AgentCard, Fleet } from '../../../protocol/app-server/v103';
import { Button } from '@/components/ui/button';
import { useTranslation } from '../locale/react';
import { useRef, useState } from 'react';
import { MemberStatus, type FleetCards } from './FleetCard';
import type { AppServerClient } from '../client/app-server';
import { initials } from './fleetCss';

type Actions = {
  inspect: (member: Fleet['members'][number]) => void;
  openSession: (member: Fleet['members'][number]) => void;
};

type MemberNode = Node<Actions & {
  click: React.RefObject<number | undefined>;
  client: AppServerClient;
  member: Fleet['members'][number];
  card?: AgentCard;
  name: string;
  incoming: number;
  outgoing: number;
  active: boolean;
  ports: Set<string>;
}, 'member'>;

function Member({ data }: NodeProps<MemberNode>) {
  const tx = useTranslation();
  const { click } = data;
  const duties = data.card?.claims.duties;
  return <div className={`relative grid w-68 grid-cols-1 gap-2 rounded-lg border bg-card px-3.5 py-3 shadow-xs ${data.active ? 'border-primary ring-2 ring-primary/15' : 'border-input'}`}>
    <div className="flex items-center gap-2">
      <span className="flex size-8 shrink-0 items-center justify-center rounded-lg bg-primary/10 text-xs font-semibold text-primary">{initials(data.name)}</span>
      <div className="min-w-0 flex-1">
        <div className="truncate text-sm font-semibold text-foreground" title={data.name}>{data.name}</div>
        <MemberStatus client={data.client} member={data.member} card={data.card}/>
      </div>
    </div>
    <p className="m-0 line-clamp-2 min-h-10 text-[13px] leading-5 wrap-anywhere text-muted-foreground" title={duties || data.member.session_id}>{duties || data.member.session_id}</p>
    <div className="border-t pt-2 text-xs text-muted-foreground">{tx('sidebar:fleet.sendsTo')} {data.outgoing} · {tx('sidebar:fleet.receivesFrom')} {data.incoming}</div>
    <button type="button" className="absolute inset-0 cursor-grab rounded-lg border-0 bg-transparent active:cursor-grabbing focus-visible:ring-2 focus-visible:ring-ring"
      aria-label={data.name} aria-haspopup="dialog"
      onClick={event => {
        window.clearTimeout(click.current);
        if (event.detail === 0) { data.inspect(data.member); return; }
        const card = event.currentTarget;
        // Delay the drawer so its backdrop cannot intercept the second click.
        click.current = window.setTimeout(() => {
          if (card.isConnected && !card.closest('[hidden]')) data.inspect(data.member);
        }, 300);
      }}
      onDoubleClick={() => { window.clearTimeout(click.current); data.openSession(data.member); }}/>
    {ports.map(port => {
      const [side, type] = port.split(':') as [Position, 'source' | 'target'];
      const vertical = side === Position.Top || side === Position.Bottom;
      const outgoing = type === 'source';
      const upper = (side === Position.Right || side === Position.Bottom) === outgoing;
      const offset = upper ? (outgoing ? '22%' : '38%') : (outgoing ? '78%' : '62%');
      return <Handle key={port} id={port} type={type} position={side} isConnectable={false}
        className="size-2! rounded-full! border-2! border-primary! bg-card!"
        style={{ opacity: data.ports.has(port) ? 1 : 0, [vertical ? 'left' : 'top']: offset }}/>;
    })}
  </div>;
}
const ports = Object.values(Position).flatMap(side => [`${side}:source`, `${side}:target`]);
const nodeTypes = { member: Member };
const fit = { padding: 0.16, maxZoom: 1 };

function Zoom() {
  const tx = useTranslation();
  const flow = useReactFlow();
  return <Panel position="bottom-right" className="flex items-center gap-1 rounded-lg border bg-card p-1 shadow-xs">
    <Button variant="ghost" size="icon-sm" aria-label={tx('workflows:canvas.zoom-out')} onClick={() => void flow.zoomOut()}><MinusIcon/></Button>
    <Button variant="ghost" size="icon-sm" aria-label={tx('workflows:canvas.fit')} onClick={() => void flow.fitView(fit)}><MaximizeIcon/></Button>
    <Button variant="ghost" size="icon-sm" aria-label={tx('workflows:canvas.zoom-in')} onClick={() => void flow.zoomIn()}><PlusIcon/></Button>
  </Panel>;
}

export function FleetGraph({ fleet, selected, name, inspect, openSession, client, cards }: Actions & {
  client: AppServerClient; cards: FleetCards; fleet: Fleet; selected?: string; name: (id: string) => string;
}) {
  const tx = useTranslation();
  const click = useRef<number | undefined>(undefined);
  const { members, edges } = fleet;
  const [positions, move] = useState<Record<string, { x: number; y: number }>>({});
  const nodes: MemberNode[] = members.map(member => ({
    id: member.membership_id, type: 'member', position: { x: 0, y: 0 }, ariaLabel: name(member.membership_id),
    data: { client, click, member, inspect, openSession, card: cards.cards?.get(member.membership_id), name: name(member.membership_id), active: selected === member.membership_id, incoming: 0, outgoing: 0, ports: new Set<string>() },
  }));
  const byId = new Map(nodes.map(node => [node.id, node]));
  for (const { source, target } of edges) {
    byId.get(source)!.data.outgoing++;
    byId.get(target)!.data.incoming++;
  }
  // Keep the busiest member opposite its peers. Disconnected members share the first column.
  const degree = (node: MemberNode) => node.data.incoming + node.data.outgoing;
  const hub = nodes.reduce((a, b) => degree(a) >= degree(b) ? a : b);
  const columns: [MemberNode[], MemberNode[]] = [[], []];
  nodes.forEach((node, i) => {
    const left = degree(hub) ? node === hub || !degree(node) : i % 2 === 0;
    columns[left ? 0 : 1].push(node);
  });
  columns.forEach((column, x) => column.forEach((node, i) => {
    node.position = positions[node.id] ?? { x: x * 474, y: (i - (column.length - 1) / 2) * 216 };
  }));
  const links = edges.map(({ source, target }) => {
    const a = byId.get(source)!, b = byId.get(target)!;
    const dx = b.position.x - a.position.x;
    const dy = b.position.y - a.position.y;
    const horizontal = Math.abs(dx) > Math.abs(dy);
    const forward = horizontal ? dx > 0 : dy > 0;
    const start = horizontal ? Position.Right : Position.Bottom;
    const end = horizontal ? Position.Left : Position.Top;
    const sourceHandle = `${forward ? start : end}:source`, targetHandle = `${forward ? end : start}:target`;
    a.data.ports.add(sourceHandle);
    b.data.ports.add(targetHandle);
    const color = a.data.active || b.data.active ? 'var(--primary)' : 'var(--muted-foreground)';
    return { id: `${source}:${target}`, source, target, sourceHandle, targetHandle,
      style: { stroke: color, strokeWidth: 1.75 }, markerEnd: { type: MarkerType.ArrowClosed, color } };
  });
  return <div role="region" aria-label={tx('sidebar:fleet.graph', { members: members.length, edges: edges.length })}
    className="min-h-0 flex-1 overflow-hidden bg-background">
    <ReactFlow nodes={nodes} edges={links} nodeTypes={nodeTypes} fitView fitViewOptions={fit} minZoom={0.1}
      nodesConnectable={false} edgesFocusable={false} deleteKeyCode={null} multiSelectionKeyCode={null}
      onNodeDragStart={() => window.clearTimeout(click.current)}
      onNodesChange={changes => {
        const moved = changes.filter(change => change.type === 'position');
        if (moved.length) move(previous => {
          const next = { ...previous };
          for (const change of moved) if (change.position) next[change.id] = change.position;
          return next;
        });
      }}
      zoomOnDoubleClick={false} nodesFocusable={false} attributionPosition="bottom-left">
      <Background variant={BackgroundVariant.Dots} gap={18} size={1} className="[--xy-background-pattern-dots-color-default:var(--input)]"/>
      <Zoom/>
    </ReactFlow>
  </div>;
}
