import { Fragment, lazy, useMemo, useRef } from 'react';
import { MarkdownText, useSettledMarkdownParts } from './MarkdownText';
import type { MarkdownFileMentions } from './FileLinks';
import { parseExpress, type ExpressNode, type ExpressSurface } from './a2ui-express';
import { IncrementalMarkdownParser, type PositionedBlock } from './incremental';
import { parseGfm } from './parse';
import { ExpressCard } from './ExpressCard';
import { ExpressGeneration } from './ExpressGeneration';
import { ExpressInvalid } from './ExpressInvalid';
import { useTranslation } from '../../locale/react';

const PlaygroundExpress = lazy(() => import('./PlaygroundExpress'));
type Part = { start: number; text: string; tree?: ExpressSurface; source?: string; draft?: string; invalid?: string };
interface ExpressCache {
  text: string;
  surfaces: Map<string, ExpressSurface | null>;
}

/** Absolute source offsets where a wrapper line may open an inline view. */
function surfaceStarts(block: PositionedBlock, offset: number, starts: Set<number>): void {
  const { node } = block;
  if (node.type === 'html' || node.type === 'code') {
    starts.add(block.key + offset);
    return;
  }
  // A wrapper directly after a paragraph line is inline HTML inside that
  // paragraph, which CommonMark never promotes to its own block. Accept only
  // an `html` child that begins the wrapper itself, so comments and other raw
  // HTML that merely contain `<a2ui>` lines stay literal prose.
  if (node.type !== 'paragraph') return;
  const base = node.position?.start.offset ?? 0;
  for (const child of node.children) {
    if (child.type === 'html' && child.value.startsWith('<a2ui>')) {
      starts.add(block.key + (child.position?.start.offset ?? base) - base + offset);
    }
  }
}

/**
 * Top-level block starts that may open an inline view. The Markdown grammar,
 * not a second line grammar, decides whether a wrapper line actually starts
 * an HTML or code block. A raw scan would mistake wrappers inside fenced or
 * indented code, HTML comments, multiline code spans, block quotes and lists
 * for surfaces and split the surrounding prose.
 *
 * Detection reuses {@link IncrementalMarkdownParser} with the streaming
 * grammar, so a growing reply pays for its frozen prefix once and per-chunk
 * work stays proportional to the tail. The streaming grammar also keeps a
 * settled math block from swallowing a wrapper that the prose split renders
 * separately.
 */
class SurfaceBlockStarts {
  private parser: IncrementalMarkdownParser | undefined;
  private text: string | null = null;
  private offset = 0;
  private generation = -1;
  private frozenCount = 0;
  private readonly frozenStarts = new Set<number>();
  private tailStarts: readonly number[] = [];

  /** @returns Absolute source offsets of top-level HTML and code block starts. */
  update(text: string): ReadonlySet<number> {
    // The grammar strips an initial BOM while offsets stay relative to the
    // stripped source, so parse without it and translate back to reader offsets.
    const offset = text.startsWith('\uFEFF') ? 1 : 0;
    const source = offset === 0 ? text : text.slice(offset);
    if (this.parser === undefined || this.offset !== offset || (this.text !== null && !source.startsWith(this.text))) {
      this.parser = new IncrementalMarkdownParser(parseGfm);
      this.text = null;
      this.offset = offset;
      this.generation = -1;
      this.frozenCount = 0;
      this.frozenStarts.clear();
      this.tailStarts = [];
    }
    if (source === this.text) return this.frozenStarts;
    const { frozen, tail: tailBlocks, generation } = this.parser.update(source);
    if (generation !== this.generation) {
      this.generation = generation;
      this.frozenCount = 0;
      this.frozenStarts.clear();
    }
    // Frozen starts accumulate once; each frame replaces only the tail's
    // contribution, so per-chunk work tracks the tail instead of the reply.
    // Drop the previous tail first: a block that froze this frame is added
    // below and must not be removed with its old tail contribution.
    for (const key of this.tailStarts) this.frozenStarts.delete(key);
    for (const block of frozen.slice(this.frozenCount)) surfaceStarts(block, offset, this.frozenStarts);
    this.frozenCount = frozen.length;
    const tail = new Set<number>();
    for (const block of tailBlocks) surfaceStarts(block, offset, tail);
    this.tailStarts = [...tail];
    for (const key of this.tailStarts) this.frozenStarts.add(key);
    this.text = source;
    return this.frozenStarts;
  }
}

function needsPlayground(node: ExpressNode): boolean {
  return node.kind === 'Unsupported' || ['AreaChart', 'CandlestickChart', 'StockTicker'].includes(node.kind)
    || ((node.kind === 'LineChart' || node.kind === 'BarChart') && Object.hasOwn(node.props, 'data'))
    || node.children.some(needsPlayground);
}

function expressParts(source: string, streaming: boolean, cache: ExpressCache, surfaceBlocks: SurfaceBlockStarts): Part[] {
  // Only a bare wrapper line can open a surface, so anything else keeps the
  // fast path and never pays for the block scan.
  if (!/^ {0,3}<a2ui>[ \t]*\r?$/m.test(source)) return [{ start: 0, text: source }];
  if (!source.startsWith(cache.text)) cache.surfaces.clear();
  cache.text = source;
  const starts = surfaceBlocks.update(source);
  const parts: Part[] = [];
  let consumed = 0;
  let fence: { marker: string; start: number; body: number } | undefined;
  let tag: { start: number; body: number } | undefined;
  function append(start: number, end: number, body: string) {
    let tree = cache.surfaces.get(body);
    if (tree === undefined) tree = parseExpress(body);
    // Retain every parsed surface for this reply. A reparse returns a new
    // object, and ExpressCard treats a new identity as a new model, silently
    // discarding local control edits on the next streaming append. The map is
    // bounded by the reply's own surfaces, which are all rendered anyway.
    cache.surfaces.set(body, tree);
    if (consumed < start) parts.push({ start: consumed, text: source.slice(consumed, start) });
    parts.push(!tree || needsPlayground(tree.root)
      ? { start, text: source.slice(start, end), source: body, tree: tree ?? undefined }
      : { start, text: body, tree });
    consumed = end;
  }
  for (const line of source.matchAll(/^.*(?:\r?\n|$)/gm)) {
    const text = line[0].trimEnd();
    const end = line.index + line[0].length;
    if (tag !== undefined) {
      if (text.trim() === '</a2ui>') {
        append(tag.start, end, source.slice(tag.start, end));
        tag = undefined;
      }
      continue;
    }
    const marker = /^( {0,3})(`{3,}|~{3,})(.*)$/.exec(text);
    if (fence) {
      if (marker && marker[2][0] === fence.marker[0] && marker[2].length >= fence.marker.length && !marker[3].trim()) {
        const body = source.slice(fence.body, line.index).trim();
        // Only an explicit wrapper makes a fence a live surface; a fenced
        // sample in any language, including `a2ui`, stays code.
        if (body.startsWith('<a2ui>') && body.endsWith('</a2ui>')) append(fence.start, end, body);
        fence = undefined;
      }
    } else if (marker && (marker[2][0] === '~' || !marker[3].includes('`')) && starts.has(line.index + marker[1].length)) {
      // A code block's position starts at its delimiter, after any indentation.
      fence = { marker: marker[2], start: line.index, body: end };
    } else if (starts.has(line.index) && /^ {0,3}<a2ui>$/.test(text)) {
      tag = { start: line.index, body: end };
    }
  }
  const openFence = fence && source.slice(fence.body).trimStart().startsWith('<a2ui>');
  const pending = tag?.start ?? (openFence ? fence?.start : undefined);
  if (streaming && pending !== undefined) {
    if (consumed < pending) parts.push({ start: consumed, text: source.slice(consumed, pending) });
    const body = tag === undefined ? source.slice(fence?.body ?? pending) : source.slice(tag.body);
    parts.push({ start: pending, text: '', draft: body.replace(/^\s*<a2ui>\s*/, '') });
    return parts;
  }
  if (pending !== undefined) {
    if (consumed < pending) parts.push({ start: consumed, text: source.slice(consumed, pending) });
    parts.push({ start: pending, text: '', invalid: source.slice(pending) });
    return parts;
  }
  if (consumed < source.length || !parts.length) parts.push({ start: consumed, text: source.slice(consumed) });
  return parts;
}

/** A part is prose when it carries none of the inline-view payloads. */
function isProse(part: Part): boolean {
  return part.tree === undefined && part.source === undefined && part.draft === undefined && part.invalid === undefined;
}

export function AssistantMarkdown({ text, streaming = false, fileMentions }: { text: string; streaming?: boolean; fileMentions?: MarkdownFileMentions }) {
  const cache = useRef<ExpressCache>({ text: '', surfaces: new Map() });
  const surfaceBlocks = useRef(new SurfaceBlockStarts());
  const parts = useMemo(() => expressParts(text, streaming, cache.current, surfaceBlocks.current), [text, streaming]);
  const tx = useTranslation();
  const prose = useMemo(() => !streaming && parts.length > 1 ? parts.map(part => isProse(part) ? part.text : null) : undefined, [parts, streaming]);
  const document = useSettledMarkdownParts(prose, fileMentions);
  return <>{parts.map((part, index) => <Fragment key={part.start}>
    {part.draft !== undefined || part.source || part.tree || part.invalid !== undefined
      ? <ExpressGeneration live={streaming} draft={part.draft} contentKey={part.source ?? (part.tree ? part.text : part.invalid)}>
        {part.source
          ? <PlaygroundExpress key={part.source} source={part.source} tree={part.tree} streaming={streaming}/>
          : part.tree
            ? <ExpressCard key={part.text} surface={part.tree} streaming={streaming}/>
            : <ExpressInvalid source={part.invalid ?? ''} error={tx('interactions:express.unclosed')}/>}
      </ExpressGeneration>
      : document ? document.parts[index] : <MarkdownText text={part.text} streaming={streaming && index === parts.length - 1} fileMentions={fileMentions}/>}
  </Fragment>)}
    {document?.footnotes}
  </>;
}
