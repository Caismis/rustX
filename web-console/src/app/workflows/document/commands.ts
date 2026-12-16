import { deleteNodePresentation, orderedKeys, renameNodePresentation, requireVacantNodePresentation } from './presentation';
import { setOrder } from './geometry';
import { codeDefaults } from './code';
import { CONTENT_PAGE_BYTES } from './content';
import {
  blockAt, edgesOf, isContainer, nodeAt, sameBlockPath, updateBlock, type Block, type BlockPath, type Edge, type NodeDefinition, type NodeKind,
  type WorkflowDocument,
} from './model';
import { authoredEdge, edgePort, outputPorts, portsOf, RESERVED_PORTS, TIMEOUT_PORT, type ControlPort } from './ports';
import { renameProducer, rewriteBlockReferences, rewriteRoundReferences, rewriteScopeReferences } from './references';

/** Why an editing command was refused. The document is unchanged. These are
 * canvas ergonomics only; the native compiler remains the graph authority. */
export type RejectionCode =
  | 'invalid_identifier' | 'reserved_identifier' | 'reserved_port' | 'duplicate_identifier' | 'missing_node'
  | 'missing_edge' | 'return_has_no_successor' | 'invalid_port' | 'duplicate_edge' | 'self_edge'
  | 'last_node' | 'missing_field' | 'invalid_fragment' | 'cross_scope' | 'limit_exceeded' | 'invalid_geometry' | 'unsupported_insertion' | 'unsupported_schema_rename' | 'pending_input';

export class CommandRejected extends Error {
  constructor(readonly code: RejectionCode) { super(code); this.name = 'CommandRejected'; }
}

/** Native local keys; node IDs reserve args. */
export function validLocalKey(value: string): RejectionCode | undefined {
  return !value.length || value.length > 64 || /[^A-Za-z0-9_-]/.test(value) ? 'invalid_identifier' : undefined;
}
export function validNodeId(value: string): RejectionCode | undefined {
  return validLocalKey(value) ?? (value === 'args' ? 'reserved_identifier' : undefined);
}

/** Native aggregate bounds, enforced before accepting structural growth. */
export function boundedDocument(document: WorkflowDocument): WorkflowDocument {
  let count = 0;
  const visit = (block: Block, depth: number) => {
    if (depth > 8) throw new CommandRejected('limit_exceeded');
    for (const node of Object.values(block.nodes)) {
      if (++count > 256) throw new CommandRejected('limit_exceeded');
      if (isContainer(node)) visit(node.body, depth + 1);
    }
  };
  visit(document.block, 0);
  return document;
}

/** A new body: only its entry, as Dify's Loop Start and Iteration Start. */
export function emptyBody(start: string): Block {
  return { nodes: { [start]: { type: 'start' } }, edges: [] };
}

/** The editable starting definition of each native node kind. Incomplete
 * fields (an unchosen profile or Tool) are left for the author and reported
 * by the native check; nothing is invented to make a graph pass. */
export function nodeTemplate(kind: NodeKind, id: string = kind): NodeDefinition {
  switch (kind) {
    case 'code': return codeDefaults();
    case 'read_content': return { type: 'read_content', source: { type: 'reference', path: [] }, offset: { type: 'literal', value: 0 }, limit: CONTENT_PAGE_BYTES };
    case 'template': return { type: 'template', variables: { arg1: { type: 'reference', path: [] } }, template: '{{ arg1 }}' };
    case 'list': return { type: 'list', input: { type: 'reference', path: [] } };
    case 'classifier': return { type: 'classifier', model: { mode: 'session' }, input: { type: 'reference', path: [] }, instruction: [], classes: [{ id: 'class_1', label: /* i18n-raw: authored classifier default label stored in the document */ 'CLASS 1', description: [] }, { id: 'class_2', label: /* i18n-raw: authored classifier default label stored in the document */ 'CLASS 2', description: [] }] };
    case 'aggregate': return { type: 'aggregate', grouped:false, groups: [{ name: 'Group1', variables: [] }] };
    // As Dify's Agent: the final reply is its `text` until outputs are declared.
    case 'agent': return { type: 'agent', profile: '', task: [], output: { type: 'text' } };
    // As Dify's LLM node: an empty system prompt, then an empty user turn.
    case 'model': return { type: 'model', model: { mode: 'session' }, messages: [{ role: 'system', content: [] }, { role: 'user', content: [] }], output: { type: 'text' } };
    case 'tool': return { type: 'tool', selector: { origin: 'builtin', name: '' }, arguments: { type: 'object', fields: {} }, result: { type: 'text' } };
    case 'branch': return { type: 'branch', cases: [{ id: 'true', condition: { type: 'and', predicates: [] } }] };
    // As Dify's Human Input: content and actions to write, and a timeout.
    case 'review': return { type: 'review', content: [], actions: [], timeout_seconds: '3600' };
    // As Dify's defaults: ten rounds, sequential, terminate on error, flattened.
    case 'loop': return { type: 'loop', loop_count: 10, body: emptyBody(`${id}_start`) };
    case 'iteration': return { type: 'iteration', iterator: { type: 'reference', path: [] }, output: { type: 'reference', path: [] }, parallel_nums: 10, body: emptyBody(`${id}_start`) };
    case 'loop_end': return { type: 'loop_end' };
    case 'assigner': return { type: 'assigner', items: [] };
    case 'return': return { type: 'return', outputs: [] };
  }
}

/** The first free `<kind>`, `<kind>_2`, … id in a block. */
export function freshIdentifier(block: Block, base: string): string {
  return freshKey(Object.keys(block.nodes),base);
}

export function freshKey(names: readonly string[], base: string): string {
  if (!names.includes(base)) return base;
  for (let index=2;;index++) if (!names.includes(`${base}_${index}`)) return `${base}_${index}`;
}

/** The node IDs a new or renamed node at `path` must not take: as Dify's
 * ids, it names no node of the block, of a block around it or of a body
 * inside it, so a body never hides a variable it can read. */
function takenIdentifiers(document: WorkflowDocument, path: BlockPath): Set<string> {
  const taken = new Set<string>();
  const inside = (block: Block) => { for (const [id, node] of Object.entries(block.nodes)) { taken.add(id); if (isContainer(node)) inside(node.body); } };
  for (let depth = 0; depth < path.length; depth++) for (const id of Object.keys(blockAt(document, path.slice(0, depth))?.nodes ?? {})) taken.add(id);
  const block = blockAt(document, path); if (block) inside(block);
  return taken;
}

/** A free node id at `path`. */
export function freshNodeId(document: WorkflowDocument, path: BlockPath, base: string): string {
  const taken = takenIdentifiers(document, path);
  if (!taken.has(base)) return base;
  for (let index = 2; ; index++) if (!taken.has(`${base}_${index}`)) return `${base}_${index}`;
}

function require(block: Block | undefined): Block {
  if (!block) throw new CommandRejected('missing_node');
  return block;
}

function withEdges(block: Block, edges: Edge[]): Block {
  return { ...block, edges };
}

function checkConnection(block: Block, from: string, port: ControlPort, to: string, ignore?: number) {
  const source = nodeAt(block, from);
  if (!source || !nodeAt(block, to)) throw new CommandRejected('missing_node');
  if (source.type === 'return') throw new CommandRejected('return_has_no_successor');
  if (!portsOf(source).includes(port)) throw new CommandRejected('invalid_port');
  if (nodeAt(block, to)?.type === 'start') throw new CommandRejected('invalid_port');
  if (from === to) throw new CommandRejected('self_edge');
  if (edgesOf(block).some((edge, index) => index !== ignore && edge.from === from && edgePort(edge) === port && edge.to === to)) throw new CommandRejected('duplicate_edge');
}

export interface Connection { readonly from: string; readonly port: ControlPort }

/** Add one node, optionally connected from an eligible port. */
export function addNode(document: WorkflowDocument, path: BlockPath, kind: NodeKind, id: string, from?: Connection): WorkflowDocument {
  const block = require(blockAt(document, path));
  const invalid = validNodeId(id);
  if (invalid) throw new CommandRejected(invalid);
  if (nodeAt(block, id)) throw new CommandRejected('duplicate_identifier');
  requireVacantNodePresentation(document, path, id);
  const added = { ...block, nodes: { ...block.nodes, [id]: nodeTemplate(kind, id) } };
  if (from) checkConnection(added, from.from, from.port, id);
  return boundedDocument(updateBlock(document, path, () => from ? withEdges(added, [...edgesOf(added), authoredEdge(from.from, from.port, id)]) : added));
}

/** Inserting into an edge is a single transaction. A single-exit node can
 * preserve the existing continuation; multi-exit and terminal nodes cannot. */
export function insertNode(document: WorkflowDocument, path: BlockPath, index: number, kind: NodeKind, id: string): WorkflowDocument {
  const block = require(blockAt(document, path)), edge = edgesOf(block)[index];
  if (!edge) throw new CommandRejected('missing_edge');
  requireSingleExit(kind);
  let next = disconnect(document, path, [index]);
  next = addNode(next, path, kind, id, { from: edge.from, port: edgePort(edge) });
  return connect(next, path, id, 'next', edge.to);
}

/** As Dify's input-side "+": a new single-exit node continues to `to`. */
export function addBefore(document: WorkflowDocument, path: BlockPath, kind: NodeKind, id: string, to: string): WorkflowDocument {
  requireSingleExit(kind);
  if (!nodeAt(require(blockAt(document, path)), to)) throw new CommandRejected('missing_node');
  return connect(addNode(document, path, kind, id), path, id, 'next', to);
}

function requireSingleExit(kind: NodeKind) {
  if (outputPorts(kind).length !== 1 || outputPorts(kind)[0] !== 'next') throw new CommandRejected('unsupported_insertion');
}

/** Delete nodes and the edges that touch them. References to deleted
 * values stay as authored for the native check to report; nothing is rewired. */
export function deleteNodes(document: WorkflowDocument, path: BlockPath, ids: readonly string[]): WorkflowDocument {
  const block = require(blockAt(document, path));
  const doomed = new Set(ids.filter(id => nodeAt(block, id)));
  if (!doomed.size) throw new CommandRejected('missing_node');
  if ([...doomed].some(id => block.nodes[id].type === 'start')) throw new CommandRejected('invalid_port');
  if (doomed.size === Object.keys(block.nodes).length) throw new CommandRejected('last_node');
  const next = updateBlock(document, path, current => ({
    ...current,
    nodes: Object.fromEntries(Object.entries(current.nodes).filter(([id]) => !doomed.has(id))),
    edges: edgesOf(current).filter(edge => !doomed.has(edge.from) && !doomed.has(edge.to)),
  }));
  return deleteNodePresentation(next, path, doomed);
}

/** Rename one node and every structured identity naming it in its lexical
 * block: edges and references. Task text is never touched. */
export function renameNode(document: WorkflowDocument, path: BlockPath, from: string, to: string): WorkflowDocument {
  const block = require(blockAt(document, path));
  if (!nodeAt(block, from)) throw new CommandRejected('missing_node');
  if (from === to) return document;
  const invalid = validNodeId(to);
  if (invalid) throw new CommandRejected(invalid);
  if (takenIdentifiers(document, path).has(to)) throw new CommandRejected('duplicate_identifier');
  requireVacantNodePresentation(document, path, to);
  // A body's own nodes are also read by its container's round fields.
  const parent = path.slice(0, -1), owner = path.at(-1)?.node;
  const outer = owner ? updateBlock(document, parent, current => ({ ...current, nodes: { ...current.nodes, [owner]: rewriteRoundReferences(current.nodes[owner], renameProducer(from, to)) } })) : document;
  const next = updateBlock(outer, path, current => {
    const renamed = rewriteBlockReferences(current, renameProducer(from, to));
    return {
      ...renamed,
      nodes: Object.fromEntries(Object.entries(renamed.nodes).map(([id, node]) => [id === from ? to : id, node])),
      edges: edgesOf(renamed).map(edge => ({ ...edge, from: edge.from === from ? to : edge.from, to: edge.to === from ? to : edge.to })),
    };
  });
  return renameNodePresentation(next, path, from, to);
}

/** A Loop variable is a declaration: its targets and structured consumers move
 * with its label in the same document transaction. */
export function renameLoopVariable(document: WorkflowDocument, path: BlockPath, owner: string, from: string, to: string): WorkflowDocument {
  const loop = nodeAt(require(blockAt(document, path)), owner);
  if (loop?.type !== 'loop' || !loop.loop_variables?.some(variable => variable.label === from)) throw new CommandRejected('missing_field');
  if (from === to) return document;
  const invalid = validLocalKey(to); if (invalid) throw new CommandRejected(invalid);
  if (loop.loop_variables.some(variable => variable.label === to)) throw new CommandRejected('duplicate_identifier');
  const rewrite = (reference: readonly string[]) => reference[0] === owner && reference[1] === from ? [owner, to, ...reference.slice(2)] : undefined;
  const parent = path.slice(0, -1), container = path.at(-1)?.node;
  const outer = container ? updateBlock(document, parent, block => ({ ...block, nodes: { ...block.nodes, [container]: rewriteRoundReferences(block.nodes[container], rewrite) } })) : document;
  return updateBlock(outer, path, block => {
    const renamed = rewriteBlockReferences(block, rewrite), node = renamed.nodes[owner] as typeof loop;
    return { ...renamed, nodes: { ...renamed.nodes, [owner]: { ...node, loop_variables: node.loop_variables!.map(variable => variable.label === from ? { ...variable, label: to } : variable) } } };
  });
}

export function connect(document: WorkflowDocument, path: BlockPath, from: string, port: ControlPort, to: string): WorkflowDocument {
  const block = require(blockAt(document, path));
  checkConnection(block, from, port, to);
  return updateBlock(document, path, current => withEdges(current, [...edgesOf(current), authoredEdge(from, port, to)]));
}

/** Addressed endpoints cannot bind across private native Blocks, even when
 * both scopes contain the same local id or the same renderer parent. */
export function connectAddressed(document: WorkflowDocument, from: { block: BlockPath; node: string; port: ControlPort }, to: { block: BlockPath; node: string }): WorkflowDocument {
  if (!sameBlockPath(from.block, to.block)) throw new CommandRejected('cross_scope');
  return connect(document, from.block, from.node, from.port, to.node);
}

export function disconnect(document: WorkflowDocument, path: BlockPath, indexes: readonly number[]): WorkflowDocument {
  const block = require(blockAt(document, path));
  const removed = new Set(indexes);
  if (indexes.some(index => !edgesOf(block)[index])) throw new CommandRejected('missing_edge');
  return updateBlock(document, path, current => withEdges(current, edgesOf(current).filter((_, index) => !removed.has(index))));
}

/** Move one edge's source port or destination, keeping its position. */
export function reconnect(document: WorkflowDocument, path: BlockPath, index: number, from: string, port: ControlPort, to: string): WorkflowDocument {
  const block = require(blockAt(document, path));
  if (!edgesOf(block)[index]) throw new CommandRejected('missing_edge');
  checkConnection(block, from, port, to, index);
  return updateBlock(document, path, current => withEdges(current, edgesOf(current).map((edge, at) => at === index ? authoredEdge(from, port, to) : edge)));
}

/** Replace one node's definition from its inspector. A change of kind is
 * not an edit; the inspector edits only the node's own fields. */
export function replaceNode(document: WorkflowDocument, path: BlockPath, id: string, node: NodeDefinition): WorkflowDocument {
  const block = require(blockAt(document, path));
  const current = nodeAt(block, id);
  if (!current || current.type !== node.type) throw new CommandRejected('missing_node');
  return updateBlock(document, path, owner => ({ ...owner, nodes: { ...owner.nodes, [id]: node } }));
}

/** As Dify's Change Node: the node becomes a new `kind` in place, under its
 * own ID. Its incoming connections stay; of its outgoing ones, those of
 * its ordinary exit (else of its first exit) move to the new node's first
 * exit, and the rest go, as their exits do. */
export function changeNode(document: WorkflowDocument, path: BlockPath, id: string, kind: NodeKind): WorkflowDocument {
  const block = require(blockAt(document, path)), current = nodeAt(block, id);
  if (!current || current.type === 'start') throw new CommandRejected('missing_node');
  const node = nodeTemplate(kind, id), exit = portsOf(node)[0];
  const outgoing = edgesOf(block).filter(edge => edge.from === id);
  const kept = outgoing.some(edge => edgePort(edge) === 'next') ? 'next' : outgoing[0] && edgePort(outgoing[0]);
  const edges = edgesOf(block).flatMap(edge => edge.from !== id ? [edge] : exit !== undefined && edgePort(edge) === kept ? [authoredEdge(id, exit, edge.to)] : []);
  return boundedDocument(updateBlock(document, path, owner => withEdges({ ...owner, nodes: { ...owner.nodes, [id]: node } }, edges)));
}

/** Set the Workflow description and total timeout. An omitted timeout uses the native default. */
export function setWorkflow(document: WorkflowDocument, fields: { description: string; timeout_seconds?: string }): WorkflowDocument {
  const { timeout_seconds: _previous, ...rest } = document;
  return fields.timeout_seconds === undefined ? { ...rest, description: fields.description } : { ...rest, description: fields.description, timeout_seconds: fields.timeout_seconds };
}

/** Cases keep stable exit IDs while their order defines IF / ELIF precedence. */
export function addBranchCase(document: WorkflowDocument, path: BlockPath, id: string): WorkflowDocument {
  return updateBlock(document, path, block => {
    const node = nodeAt(block, id);
    if (node?.type !== 'branch') throw new CommandRejected('missing_node');
    let index = 2; while (node.cases.some(item => item.id === `case_${index}`)) index++;
    return { ...block, nodes: { ...block.nodes, [id]: { ...node, cases: [...node.cases, { id: `case_${index}`, condition: { type: 'and', predicates: [] } }] } } };
  });
}
export function removeBranchCase(document: WorkflowDocument, path: BlockPath, id: string, caseId: string): WorkflowDocument {
  return updateBlock(document, path, block => {
    const node = nodeAt(block, id);
    if (node?.type !== 'branch' || node.cases.length < 2 || !node.cases.some(item => item.id === caseId)) throw new CommandRejected('missing_field');
    return { ...block, nodes: { ...block.nodes, [id]: { ...node, cases: node.cases.filter(item => item.id !== caseId) } },
      edges: edgesOf(block).filter(edge => edge.from !== id || edgePort(edge) !== caseId) };
  });
}

/** Replace one node and drop its connections on exits it no longer has, as
 * Dify does when routes or a fail branch go away. */
export function replaceNodeExits(document: WorkflowDocument, path: BlockPath, id: string, node: NodeDefinition): WorkflowDocument {
  const next = replaceNode(document, path, id, node), ports = new Set(portsOf(node));
  return updateBlock(next, path, block => withEdges(block, edgesOf(block).filter(edge => edge.from !== id || ports.has(edgePort(edge)))));
}

/** An Agent route or a Human Input action is named by its exit, so renaming
 * one moves its connections. */
export function renameExit(document: WorkflowDocument, path: BlockPath, id: string, from: string, to: string): WorkflowDocument {
  return updateBlock(document, path, block => {
    const node = nodeAt(block, id);
    const exits = node?.type === 'agent' ? node.routes : node?.type === 'review' ? node.actions : node?.type === 'classifier' ? node.classes : undefined;
    if (!node || !exits?.some(exit => exit.id === from)) throw new CommandRejected('missing_field');
    if (from === to) return block;
    const invalid = validLocalKey(to);
    if (invalid) throw new CommandRejected(invalid);
    if (RESERVED_PORTS.includes(to) || node.type === 'review' && to === TIMEOUT_PORT) throw new CommandRejected('reserved_port');
    if (exits.some(exit => exit.id === to)) throw new CommandRejected('duplicate_identifier');
    const renamed = node.type === 'classifier' ? { ...node, classes: node.classes.map(item => item.id === from ? { ...item, id: to } : item) } : node.type === 'agent' ? { ...node, routes: node.routes!.map(route => route.id === from ? { ...route, id: to } : route) }
      : { ...node, actions: (node as Extract<NodeDefinition, { type: 'review' }>).actions.map(action => action.id === from ? { ...action, id: to } : action) };
    return { ...block, nodes: { ...block.nodes, [id]: renamed },
      edges: edgesOf(block).map(edge => edge.from === id && edgePort(edge) === from ? authoredEdge(id, to, edge.to) : edge) };
  });
}

/** Rename an aggregator's output together with every structured consumer. */
export function renameAggregateOutput(document: WorkflowDocument, path: BlockPath, id: string, from: string, to: string): WorkflowDocument {
  const invalid=validLocalKey(to); if (invalid) throw new CommandRejected(invalid);
  const next=updateBlock(document,path,block => {
    const node=nodeAt(block,id);
    if (node?.type !== 'aggregate' || !node.groups.some(group=>group.name===from)) throw new CommandRejected('missing_field');
    if (node.groups.some(group=>group.name===to)) throw new CommandRejected('duplicate_identifier');
    return {...block,nodes:{...block.nodes,[id]:{...node,groups:node.groups.map(group=>group.name===from ? {...group,name:to}:group)}}};
  });
  return rewriteScopeReferences(next,path,reference=>reference[0]===id && reference[1]===from ? [id,to,...reference.slice(2)] : undefined);
}

/** A Code output is a declared root field, so its structured readers rename too. */
export function renameCodeOutput(document: WorkflowDocument, path: BlockPath, id: string, from: string, to: string): WorkflowDocument {
  if (!/^[A-Za-z_][A-Za-z0-9_]{0,63}$/.test(to)) throw new CommandRejected('invalid_identifier');
  const target={kind:'node_output' as const,address:{block:[...path],node:id},path:[]};
  const node=nodeAt(blockAt(document,path)!,id);
  const order=orderedKeys(document,target,node?.type==='code'?Object.keys(node.outputs):[]);
  const next=updateBlock(document,path,block => {
    const node=nodeAt(block,id);
    if(node?.type!=='code' || !Object.hasOwn(node.outputs,from))throw new CommandRejected('missing_field');
    if(Object.hasOwn(node.outputs,to))throw new CommandRejected('duplicate_identifier');
    return {...block,nodes:{...block.nodes,[id]:{...node,outputs:Object.fromEntries(Object.entries(node.outputs).map(([key,value])=>[key===from?to:key,value]))}}};
  });
  const rewritten=rewriteScopeReferences(next,path,reference=>reference[0]===id && reference[1]===from ? [id,to,...reference.slice(2)] : undefined);
  return setOrder(rewritten,target,order.map(key=>key===from?to:key));
}
