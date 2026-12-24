import '@xyflow/react/dist/base.css';
import { useState } from 'react';
import { Background, BackgroundVariant, Handle, MarkerType, MiniMap, Position, ReactFlow, type Edge, type Node, type NodeProps } from '@xyflow/react';
import { ArrowLeftRightIcon, ArrowRightIcon, GridIcon, IdCardIcon, PlusIcon, Share2Icon, TriangleAlertIcon, XIcon } from 'lucide-react';
import type { Fleet } from '../../../protocol/app-server/v104';
import { Button } from '@/components/ui/button';
import { Checkbox } from '@/components/ui/checkbox';
import { useTranslation } from '../locale/react';
import { Menu } from '../presentation/primitives/Menu';
import { StateDot } from '../presentation/primitives/StateDot';
import { IconCursor, IconHand, IconOrganize } from './workflows/ui/icons';
import { CanvasTool, CanvasZoom } from './workflows/ui/editor/CanvasChrome';
import { editorCss } from './workflows/ui/editor/editorCss';
import { ActivityBadge, permissionLabel, type Activity, type FleetCards } from './FleetCard';
import { FleetSegments } from './FleetSegments';
import { fleetCss, initials } from './fleetCss';

type Member = Fleet['members'][number];
type Point = { x: number; y: number };
export type EdgeKey = { source: string; target: string };
type Props = {
  fleet: Fleet;
  cards: FleetCards;
  activities: Record<string, Activity>;
  disabled: boolean;
  name: (membershipId: string) => string;
  selected?: string;
  select: (membershipId: string | undefined) => void;
  /** Connect or disconnect one directed pair. The owner confirms a split and offers Undo. */
  setEdge: (edges: readonly EdgeKey[], enabled: boolean) => void;
  inspect: (member: Member) => void;
  openSession: (member: Member) => void;
};

const NODE_WIDTH = 248, COLUMN = 310, ROW = 144;
const fit = { padding: 0.15, maxZoom: 1 };

/** Connected components of the roster; delivery can only travel inside one. */
export function deliveryGroups(members: readonly string[], edges: readonly EdgeKey[]) {
  const peers = new Map(members.map(id => [id, new Set<string>()]));
  for (const { source, target } of edges) { peers.get(source)?.add(target); peers.get(target)?.add(source); }
  const seen = new Set<string>(), groups: string[][] = [];
  for (const id of members) {
    if (seen.has(id)) continue;
    const group = [id];
    seen.add(id);
    for (const member of group) for (const peer of peers.get(member) ?? []) if (!seen.has(peer)) { seen.add(peer); group.push(peer); }
    groups.push(group);
  }
  return groups;
}

/** Layer each group left to right from its busiest member; disconnected members share the last row. */
function organize(members: readonly string[], edges: readonly EdgeKey[]): Record<string, Point> {
  const out = new Map(members.map(id => [id, [] as string[]]));
  const degree = (id: string) => edges.filter(edge => edge.source === id || edge.target === id).length;
  for (const { source, target } of edges) { out.get(source)?.push(target); out.get(target)?.push(source); }
  const positions: Record<string, Point> = {};
  let top = 0;
  const groups = deliveryGroups(members, edges);
  const lone = groups.filter(group => group.length === 1).map(group => group[0]!);
  for (const group of groups.filter(group => group.length > 1)) {
    const root = group.reduce((a, b) => degree(b) > degree(a) ? b : a);
    const layer = new Map([[root, 0]]);
    const queue = [root];
    for (const id of queue) for (const peer of out.get(id) ?? []) if (!layer.has(peer)) { layer.set(peer, layer.get(id)! + 1); queue.push(peer); }
    const columns: string[][] = [];
    for (const id of queue) (columns[layer.get(id)!] ??= []).push(id);
    const height = Math.max(...columns.map(column => column.length));
    columns.forEach((column, x) => column.forEach((id, y) => {
      positions[id] = { x: x * COLUMN, y: top + (y + (height - column.length) / 2) * ROW };
    }));
    top += height * ROW + 24;
  }
  lone.forEach((id, index) => { positions[id] = { x: index * COLUMN, y: top }; });
  return positions;
}

type MemberNode = Node<{ name: string; activity: Activity; duties?: string | null; mode?: string; outgoing: number; incoming: number; editable: boolean }, 'member'>;

/** Separate outgoing and incoming lanes on each side keep a two-way pair from overlapping. */
const ports = [
  { id: 'r-out', type: 'source', position: Position.Right, top: 34 },
  { id: 'r-in', type: 'target', position: Position.Right, top: 74 },
  { id: 'l-in', type: 'target', position: Position.Left, top: 34 },
  { id: 'l-out', type: 'source', position: Position.Left, top: 74 },
] as const;

function MemberCard({ data, selected }: NodeProps<MemberNode>) {
  const tx = useTranslation();
  const lone = !data.outgoing && !data.incoming;
  const tone = data.activity.tone === 'error' ? 'border-destructive/60' : data.activity.tone === 'warning' ? 'border-warning/60' : 'border-input';
  return <div className={`grid w-62 gap-1.5 rounded-lg border bg-card px-3 py-2.5 shadow-xs ${selected ? 'border-primary ring-2 ring-primary/15' : tone} ${lone && !selected ? 'opacity-70' : ''}`}>
    <div className="flex min-w-0 items-center gap-2">
      <span className="flex size-7 shrink-0 items-center justify-center rounded-md bg-primary/10 text-[11px] font-semibold text-primary" aria-hidden="true">{initials(data.name)}</span>
      <div className="min-w-0 flex-1">
        <div className="truncate text-[13px] font-semibold leading-5 text-foreground">{data.name}</div>
        <div className="flex min-w-0 items-center gap-1 text-xs leading-4 text-muted-foreground"><StateDot state={data.activity.tone} size={6}/><span className="truncate">{data.activity.label}</span></div>
      </div>
    </div>
    <p className="m-0 truncate text-xs leading-5 text-muted-foreground">{data.duties || tx('sidebar:fleet.noDuties')}</p>
    <div className="flex min-w-0 items-center gap-2 text-xs text-muted-foreground">
      {lone ? <span className="text-warning-foreground">{tx('sidebar:fleet.isolated')}</span> : <span>{tx('sidebar:fleet.flowShort', { outgoing: data.outgoing, incoming: data.incoming })}</span>}
      {data.mode && <span className="ms-auto truncate">{data.mode}</span>}
    </div>
    {ports.map(port => <Handle key={port.id} id={port.id} type={port.type} position={port.position} isConnectable={data.editable}
      className={`size-2.5! rounded-full! border-2! bg-card! ${port.type === 'source' ? 'border-primary!' : 'border-muted-foreground!'}`} style={{ top: port.top }}/>)}
  </div>;
}
const nodeTypes = { member: MemberCard };

function FlowList({ title, ids, reverse, name, disabled, add, remove, open }: {
  title: string; ids: string[]; reverse: (id: string) => boolean; name: (id: string) => string; disabled: boolean;
  add?: { label: string; items: string[]; choose: (ids: string[]) => void }; remove: (id: string) => void; open: (id: string) => void;
}) {
  const tx = useTranslation();
  const [menu, setMenu] = useState(false);
  return <section className={fleetCss.section} aria-label={title}>
    <h3 className={fleetCss.sectionTitle}>{title}</h3>
    {ids.length > 0 && <ul className={fleetCss.rows}>{ids.map(id => <li key={id} className={fleetCss.row}>
      <button type="button" className="flex min-w-0 flex-1 items-center gap-2 border-0 bg-transparent p-0 text-left text-[13px] cursor-pointer" onClick={() => open(id)}>
        <span className={`${fleetCss.avatar} size-6! text-[10px]!`} aria-hidden="true">{initials(name(id))}</span>
        <span className="truncate">{name(id)}</span>
      </button>
      {reverse(id) && <ArrowLeftRightIcon className="size-3.5 flex-none text-muted-foreground" aria-label={tx('sidebar:fleet.twoWay')}/>}
      <Button size="icon-xs" variant="ghost" disabled={disabled} aria-label={tx('sidebar:fleet.disconnectFrom', { name: name(id) })} title={tx('sidebar:fleet.drop')} onClick={() => remove(id)}><XIcon aria-hidden="true"/></Button>
    </li>)}</ul>}
    {add && (add.items.length ? <Menu open={menu} onClose={() => setMenu(false)} dense autoFocus
      anchor={<Button size="sm" variant="outline" className="justify-self-start" disabled={disabled} aria-haspopup="menu" aria-expanded={menu} onClick={() => setMenu(value => !value)}><PlusIcon aria-hidden="true"/>{add.label}</Button>}
      items={[...add.items.map(id => ({ id, label: name(id) })), ...(add.items.length > 1 ? [{ type: 'separator' as const, id: '-' }, { id: '*', label: tx('sidebar:fleet.everyoneElse', { count: add.items.length }) }] : [])]}
      onSelect={id => { setMenu(false); add.choose(id === '*' ? add.items : [id]); }}/>
      : <p className={fleetCss.hint}>{tx('sidebar:fleet.connectedToEveryone')}</p>)}
  </section>;
}

function Inspector({ fleet, cards, activities, disabled, name, selected, select, edge, chooseEdge, setEdge, inspect, openSession }: Props & {
  edge?: EdgeKey; chooseEdge: (edge?: EdgeKey) => void;
}) {
  const tx = useTranslation();
  const { members, edges } = fleet;
  const has = (source: string, target: string) => edges.some(row => row.source === source && row.target === target);
  const member = members.find(row => row.membership_id === selected);
  if (edge) {
    const twoWay = has(edge.target, edge.source);
    return <aside className={fleetCss.inspector} aria-label={tx('sidebar:fleet.connection')}>
      <div className="flex items-start gap-2">
        <h3 className="m-0 me-auto flex min-w-0 flex-wrap items-center gap-1.5 text-sm font-semibold">
          <span className="truncate">{name(edge.source)}</span><ArrowRightIcon className="size-3.5" aria-label={tx('sidebar:fleet.sendsTo')}/><span className="truncate">{name(edge.target)}</span>
        </h3>
        <Button size="icon-xs" variant="ghost" aria-label={tx('sidebar:fleet.close')} onClick={() => chooseEdge(undefined)}><XIcon aria-hidden="true"/></Button>
      </div>
      <p className="m-0 text-[13px] text-muted-foreground">{twoWay ? tx('sidebar:fleet.twoWayHint') : tx('sidebar:fleet.oneWayHint', { source: name(edge.target), target: name(edge.source) })}</p>
      <div className="flex flex-wrap gap-2">
        {!twoWay && <Button size="sm" variant="outline" disabled={disabled} onClick={() => setEdge([{ source: edge.target, target: edge.source }], true)}><ArrowLeftRightIcon aria-hidden="true"/>{tx('sidebar:fleet.makeTwoWay')}</Button>}
        <Button size="sm" variant="outline" disabled={disabled} onClick={() => { chooseEdge(undefined); setEdge([edge], false); }}>{tx('sidebar:fleet.drop')}</Button>
      </div>
    </aside>;
  }
  if (!member) {
    const groups = deliveryGroups(members.map(row => row.membership_id), edges);
    const lone = groups.filter(group => group.length === 1 && members.length > 1).map(group => group[0]!);
    const missing = members.flatMap(a => members.filter(b => a !== b && !has(a.membership_id, b.membership_id)).map(b => ({ source: a.membership_id, target: b.membership_id })));
    return <aside className={fleetCss.inspector} aria-label={tx('sidebar:fleet.connections')}>
      <h3 className="m-0 text-sm font-semibold">{tx('sidebar:fleet.connections')}</h3>
      {groups.length > 1 && <div className="grid gap-1.5">
        <p className="m-0 flex items-center gap-1.5 text-[13px] text-warning-foreground"><TriangleAlertIcon className="size-3.5 flex-none" aria-hidden="true"/>{tx('sidebar:fleet.groupsWarning', { count: groups.length })}</p>
        <ul className={fleetCss.rows}>{groups.map(group => <li key={group[0]} className="text-[13px]">{group.map(name).join(', ')}</li>)}</ul>
      </div>}
      {lone.length > 0 && <ul className={fleetCss.rows}>{lone.map(id => <li key={id} className={fleetCss.row}>
        <span className="min-w-0 flex-1 truncate text-[13px]">{name(id)}</span>
        <Button size="xs" variant="ghost" onClick={() => select(id)}>{tx('sidebar:fleet.add')}</Button>
      </li>)}</ul>}
      {missing.length > 0 && members.length > 1 && <Button size="sm" variant="outline" className="justify-self-start" disabled={disabled} onClick={() => setEdge(missing, true)}>
        <ArrowLeftRightIcon aria-hidden="true"/>{tx('sidebar:fleet.connectEveryone')}
      </Button>}
      <p className={fleetCss.hint}>{tx('sidebar:fleet.dragHint')}</p>
    </aside>;
  }
  const id = member.membership_id;
  const others = members.filter(row => row.membership_id !== id).map(row => row.membership_id);
  const outgoing = edges.filter(row => row.source === id).map(row => row.target);
  const incoming = edges.filter(row => row.target === id).map(row => row.source);
  return <aside className={fleetCss.inspector} aria-label={name(id)}>
    <div className="flex items-start gap-2">
      <span className={fleetCss.avatar} aria-hidden="true">{initials(name(id))}</span>
      <div className="grid min-w-0 flex-1 justify-items-start gap-1">
        <h3 className="m-0 max-w-full truncate text-sm font-semibold">{name(id)}</h3>
        <ActivityBadge activity={activities[id] ?? { label: '', tone: 'idle' }}/>
      </div>
      <Button size="icon-xs" variant="ghost" aria-label={tx('sidebar:fleet.close')} onClick={() => select(undefined)}><XIcon aria-hidden="true"/></Button>
    </div>
    {cards.cards?.get(id)?.claims.duties && <p className="m-0 text-[13px] text-muted-foreground">{cards.cards.get(id)!.claims.duties}</p>}
    <FlowList title={tx('sidebar:fleet.sendsToCount', { count: outgoing.length })} ids={outgoing} name={name} disabled={disabled} open={select}
      reverse={target => incoming.includes(target)} remove={target => setEdge([{ source: id, target }], false)}
      add={{ label: tx('sidebar:fleet.addRecipient'), items: others.filter(target => !outgoing.includes(target)), choose: targets => setEdge(targets.map(target => ({ source: id, target })), true) }}/>
    <FlowList title={tx('sidebar:fleet.receivesFromCount', { count: incoming.length })} ids={incoming} name={name} disabled={disabled} open={select}
      reverse={source => outgoing.includes(source)} remove={source => setEdge([{ source, target: id }], false)}
      add={{ label: tx('sidebar:fleet.addSender'), items: others.filter(source => !incoming.includes(source)), choose: sources => setEdge(sources.map(source => ({ source, target: id })), true) }}/>
    <div className="mt-auto flex flex-wrap gap-2 border-t border-border pt-3">
      <Button size="sm" variant="outline" onClick={() => inspect(member)}><IdCardIcon aria-hidden="true"/>{tx('sidebar:fleet.card')}</Button>
      <Button size="sm" variant="outline" onClick={() => openSession(member)}>{tx('sidebar:fleet.openSession')}</Button>
    </div>
  </aside>;
}

function Matrix({ fleet, disabled, name, setEdge }: Pick<Props, 'fleet' | 'disabled' | 'name' | 'setEdge'>) {
  const tx = useTranslation();
  const { members, edges } = fleet;
  return <div className="min-h-0 flex-1 overflow-auto p-6 pt-16 max-sm:px-4">
    <table className="border-separate border-spacing-0 text-[13px]">
      <caption className="sr-only">{tx('sidebar:fleet.matrix')}</caption>
      <thead><tr>
        <th scope="col" className="sticky left-0 bg-background px-3 py-2 text-left text-xs font-medium text-muted-foreground">{tx('sidebar:fleet.senderReceiver')}</th>
        {members.map(column => <th key={column.membership_id} scope="col" className="max-w-32 px-3 py-2 text-left text-xs font-medium"><span className="block truncate">{name(column.membership_id)}</span></th>)}
      </tr></thead>
      <tbody>{members.map(row => <tr key={row.membership_id}>
        <th scope="row" className="sticky left-0 max-w-48 border-t border-border bg-background px-3 py-2 text-left font-medium"><span className="block truncate">{name(row.membership_id)}</span></th>
        {members.map(column => {
          const source = row.membership_id, target = column.membership_id;
          const on = edges.some(edge => edge.source === source && edge.target === target);
          return <td key={target} className="border-t border-border px-3 py-2 text-center">
            {source === target ? <span className="text-muted-foreground" aria-hidden="true">—</span>
              : <Checkbox checked={on} disabled={disabled} aria-label={tx('sidebar:fleet.sendsToPair', { source: name(source), target: name(target) })}
                onCheckedChange={checked => setEdge([{ source, target }], !!checked)}/>}
          </td>;
        })}
      </tr>)}</tbody>
    </table>
  </div>;
}

export function FleetGraph(props: Props) {
  const tx = useTranslation();
  const { fleet, cards, activities, disabled, name, selected, select, setEdge, openSession } = props;
  const { members, edges } = fleet;
  const [view, setView] = useState<'canvas' | 'matrix'>('canvas');
  const [mode, setMode] = useState<'select' | 'pan'>('select');
  const [minimap, setMinimap] = useState(true);
  const [moved, move] = useState<Record<string, Point>>({});
  // Controlled nodes are rebuilt every render, so keep the measured size React Flow reports.
  const [sizes, measure] = useState<Record<string, { width: number; height: number }>>({});
  const [edge, chooseEdge] = useState<EdgeKey>();
  const ids = members.map(member => member.membership_id);
  const layout = organize(ids, edges);
  const position = (id: string) => moved[id] ?? layout[id] ?? { x: 0, y: 0 };
  const groups = deliveryGroups(ids, edges);
  const current = edge && edges.some(row => row.source === edge.source && row.target === edge.target) ? edge : undefined;
  const nodes: MemberNode[] = members.map(member => {
    const id = member.membership_id, card = cards.cards?.get(id);
    return {
      id, type: 'member', position: position(id), measured: sizes[id], selected: id === selected, ariaLabel: name(id),
      data: {
        name: name(id), activity: activities[id] ?? { label: '', tone: 'idle' }, duties: card?.claims.duties,
        mode: card?.effective ? permissionLabel(tx, card.effective.mode) : undefined, editable: !disabled,
        outgoing: edges.filter(row => row.source === id).length, incoming: edges.filter(row => row.target === id).length,
      },
    };
  });
  const links: Edge[] = edges.map(({ source, target }) => {
    const dx = position(target).x - position(source).x;
    const [sourceHandle, targetHandle] = dx > NODE_WIDTH / 2 ? ['r-out', 'l-in'] : dx < -NODE_WIDTH / 2 ? ['l-out', 'r-in'] : ['r-out', 'r-in'];
    const hot = source === selected || target === selected || (current?.source === source && current.target === target);
    const color = hot ? 'var(--primary)' : 'var(--muted-foreground)';
    return { id: `${source}>${target}`, source, target, sourceHandle, targetHandle, selected: current?.source === source && current.target === target,
      ariaLabel: tx('sidebar:fleet.sendsToPair', { source: name(source), target: name(target) }),
      style: { stroke: color, strokeWidth: hot ? 2 : 1.5, opacity: selected && !hot ? 0.45 : 1 }, markerEnd: { type: MarkerType.ArrowClosed, color } };
  });
  const clear = () => { select(undefined); chooseEdge(undefined); };
  return <div className="flex min-h-0 flex-1 max-md:flex-col">
    <div className="relative min-h-0 min-w-0 flex-1 max-md:min-h-96" role="region" aria-label={tx('sidebar:fleet.connections')}
      onKeyDown={event => {
        const target = event.target as HTMLElement;
        if (target.closest('input, textarea, select, [role="menu"], [role="dialog"]')) return;
        if (event.key === 'Escape') clear();
        else if (view === 'canvas' && (event.key === 'Delete' || event.key === 'Backspace') && current && !disabled) { event.preventDefault(); chooseEdge(undefined); setEdge([current], false); }
        else if (view === 'canvas' && !event.ctrlKey && !event.metaKey && !event.altKey && (event.key === 'v' || event.key === 'h')) setMode(event.key === 'v' ? 'select' : 'pan');
      }}>
      {view === 'canvas' ? <div className="absolute inset-0 bg-background">
        <ReactFlow nodes={nodes} edges={links} nodeTypes={nodeTypes} fitView fitViewOptions={fit} minZoom={0.25} maxZoom={2}
          nodesConnectable={!disabled} connectionRadius={48} deleteKeyCode={null} multiSelectionKeyCode={null} selectionKeyCode={null}
          panOnDrag={mode === 'pan' ? true : [1, 2]} panOnScroll zoomOnDoubleClick={false} elevateEdgesOnSelect
          proOptions={{ hideAttribution: true }}
          onConnect={({ source, target }) => {
            if (source && target && source !== target && !edges.some(row => row.source === source && row.target === target)) setEdge([{ source, target }], true);
          }}
          onNodesChange={changes => {
            for (const change of changes) {
              if (change.type === 'select' && change.selected) { chooseEdge(undefined); select(change.id); }
              if (change.type === 'position' && change.position) move(previous => ({ ...previous, [change.id]: change.position! }));
              if (change.type === 'dimensions' && change.dimensions) { const size = change.dimensions; measure(previous => ({ ...previous, [change.id]: size })); }
            }
          }}
          onEdgesChange={changes => {
            for (const change of changes) if (change.type === 'select' && change.selected) {
              const [source, target] = change.id.split('>') as [string, string];
              select(undefined);
              chooseEdge({ source, target });
            }
          }}
          onPaneClick={clear}
          onNodeDoubleClick={(_, node) => { const member = members.find(row => row.membership_id === node.id); if (member) openSession(member); }}>
          <Background variant={BackgroundVariant.Dots} gap={18} size={1} className={editorCss.dots}/>
          {minimap && <MiniMap pannable zoomable className={editorCss.minimap} nodeClassName={editorCss.miniNode} maskColor="transparent" ariaLabel={tx('workflows:canvas.minimap')}/>}
          <div className={editorCss.rail} role="toolbar" aria-label={tx('sidebar:fleet.canvasTools')}>
            <CanvasTool label={tx('workflows:canvas.select')} active={mode === 'select'} onClick={() => setMode('select')}><IconCursor/></CanvasTool>
            <CanvasTool label={tx('workflows:canvas.pan')} active={mode === 'pan'} onClick={() => setMode('pan')}><IconHand/></CanvasTool>
            <span className={editorCss.railSeparator} aria-hidden="true"/>
            <CanvasTool label={tx('workflows:canvas.organize')} disabled={!Object.keys(moved).length} onClick={() => move({})}><IconOrganize/></CanvasTool>
          </div>
          <CanvasZoom minimap={minimap} toggleMinimap={() => setMinimap(value => !value)} fitPadding={fit.padding}/>
        </ReactFlow>
      </div> : <Matrix {...props}/>}
      <div className="absolute end-4 top-4 z-5">
        <FleetSegments label={tx('sidebar:fleet.connectionsView')} value={view} onChange={setView} options={[
          { value: 'canvas', label: tx('sidebar:fleet.canvas'), icon: <Share2Icon className="size-3.5" aria-hidden="true"/> },
          { value: 'matrix', label: tx('sidebar:fleet.matrix'), icon: <GridIcon className="size-3.5" aria-hidden="true"/> },
        ]}/>
      </div>
      <p className={editorCss.canvasStatus} role="status">
        {tx('sidebar:fleet.graphStatus', { members: members.length, edges: edges.length })}
        {groups.length > 1 && <span className="text-warning-foreground"> · {tx('sidebar:fleet.groupCount', { count: groups.length })}</span>}
      </p>
    </div>
    <Inspector {...props} edge={current} chooseEdge={chooseEdge}/>
  </div>;
}

