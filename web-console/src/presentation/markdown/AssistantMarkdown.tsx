import { Fragment, lazy, useMemo, useRef } from 'react';
import { MarkdownText, useSettledMarkdownParts } from './MarkdownText';
import type { MarkdownFileMentions } from './FileLinks';
import { parseExpress, type ExpressNode, type ExpressSurface } from './a2ui-express';
import { ExpressCard } from './ExpressCard';
import { ExpressGeneration } from './ExpressGeneration';
import { ExpressInvalid } from './ExpressInvalid';
import { useTranslation } from '../../locale/react';

const PlaygroundExpress = lazy(() => import('./PlaygroundExpress'));
type Part = { start: number; text: string; tree?: ExpressSurface; source?: string; draft?: string; invalid?: string };

function needsPlayground(node: ExpressNode): boolean {
  return node.kind === 'Unsupported' || ['AreaChart', 'CandlestickChart', 'StockTicker'].includes(node.kind)
    || ((node.kind === 'LineChart' || node.kind === 'BarChart') && Object.hasOwn(node.props, 'data'))
    || node.children.some(needsPlayground);
}

function expressParts(source: string, streaming: boolean, cache: Map<string, ExpressSurface | null>): Part[] {
  if (!/a2ui/i.test(source)) return [{ start: 0, text: source }];
  const parts: Part[] = [];
  let consumed = 0;
  let fence: { marker: string; start: number; body: number; language: string } | undefined;
  let tag: { start: number; body: number } | undefined;
  function append(start: number, end: number, body: string) {
    let tree = cache.get(body);
    if (tree === undefined) {
      tree = parseExpress(body);
      if (cache.size >= 64) {
        const oldest = cache.keys().next().value;
        if (oldest !== undefined) cache.delete(oldest);
      }
    } else cache.delete(body);
    // Reinsert on use so eviction never drops a surface still on screen.
    cache.set(body, tree);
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
    const marker = /^ {0,3}(`{3,}|~{3,})(.*)$/.exec(text);
    if (fence) {
      if (marker && marker[1][0] === fence.marker[0] && marker[1].length >= fence.marker.length && !marker[2].trim()) {
        const body = source.slice(fence.body, line.index).trim();
        // Only an explicit wrapper makes a fence a live surface; a fenced
        // sample in any language, including `a2ui`, stays code.
        if (body.startsWith('<a2ui>') && body.endsWith('</a2ui>')) append(fence.start, end, body);
        fence = undefined;
      }
    } else if (marker && (marker[1][0] === '~' || !marker[2].includes('`'))) {
      fence = { marker: marker[1], language: marker[2].trim(), start: line.index, body: end };
    } else if (/^ {0,3}<a2ui>$/.test(text)) {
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
  const cache = useRef(new Map<string, ExpressSurface | null>());
  const parts = useMemo(() => expressParts(text, streaming, cache.current), [text, streaming]);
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
