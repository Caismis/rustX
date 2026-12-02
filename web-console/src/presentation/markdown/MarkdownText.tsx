import { useTranslation } from '../../locale/react';
/* Copyright (c) 2026 DeepSeek. MIT. Source-derived; see PROVENANCE.md. */
/**
 * Untrusted assistant-Markdown renderer over the direct mdast pipeline:
 * `parse.ts` grammars, the incremental streaming parser, and `render.tsx`.
 * While a message streams, all but the trailing two blocks freeze as cached
 * React elements and only the source tail behind them re-parses per chunk,
 * so per-chunk work tracks the tail size instead of the whole reply. Frozen
 * blocks keep their source-offset keys when they cross the freeze boundary,
 * so React reconciles instead of remounting. Known deviation while
 * streaming: a reference-style link or footnote whose definition sits on the
 * other side of the freeze boundary renders literally until the settled
 * full parse self-heals it.
 */

import { memo, useContext, useMemo, useRef } from 'react'
import type { ReactNode } from 'react'
import { FileMentionsContext, type MarkdownFileMentions } from './FileLinks.tsx'
import { IncrementalMarkdownParser } from './incremental.ts'
import { parseGfm, parseGfmWithMath } from './parse.ts'
import {
  collectReferenceTargets, createReferenceTargets, renderBlocks, renderFootnoteSection,
  wrapBlockChildren,
} from './render.tsx'
import type { MarkdownLabels, MarkdownRenderContext, ReferenceTargets } from './render.tsx'
import 'katex/dist/katex.min.css'
import { markdownTextCss } from './markdownTextCss';

export type { MarkdownCodeLabels, MarkdownLabels } from './render.tsx'


function renderSettledBlocks(root: ReturnType<typeof parseGfmWithMath>, context: MarkdownRenderContext) {
  return wrapBlockChildren(renderBlocks(root.children.map((node, index) => ({
    node,
    key: node.position?.start.offset ?? -(index + 1),
  })), context), false)
}

function useMarkdownLabels() {
  const tx = useTranslation()
  return useMemo<MarkdownLabels>(() => ({ code: { copyLabel: tx('common:markdown.copy-code'), copiedLabel: tx('common:markdown.copied') }, footnotes: tx('common:markdown.footnotes') }), [tx])
}

export function useSettledMarkdownParts(parts: readonly (string | null)[] | undefined, suppliedFileMentions?: MarkdownFileMentions) {
  const contextFileMentions = useContext(FileMentionsContext)
  const fileMentions = suppliedFileMentions ?? contextFileMentions
  const labels = useMarkdownLabels()
  return useMemo(() => {
    if (!parts) return undefined
    let roots = parts.map(part => part === null ? null : parseGfmWithMath(part))
    const definitions = createReferenceTargets()
    for (const root of roots) if (root) collectReferenceTargets(root.children, definitions)
    // CommonMark recognizes reference syntax only when its label is in scope.
    // Parse each part with those labels and discard the synthetic definitions.
    const labelsInScope = [
      ...Array.from(definitions.definitions.values(), node => `[${node.identifier}]: <>`),
      ...Array.from(definitions.footnotes.values(), node => `[^${node.identifier}]: .`),
    ].join('\n')
    if (labelsInScope) {
      const prefix = `${labelsInScope}\n\n`
      roots = parts.map(part => {
        if (part === null) return null
        const root = parseGfmWithMath(prefix + part.replace(/^\uFEFF/, ''))
        return { ...root, children: root.children.filter(node => (node.position?.start.offset ?? 0) >= prefix.length) }
      })
    }
    const targets = createReferenceTargets()
    for (const root of roots) if (root) collectReferenceTargets(root.children, targets)
    const context: MarkdownRenderContext = { streaming: false, labels, fileMentions, targets, footnoteOrder: [], footnoteCounts: new Map() }
    const wrap = (children: ReactNode) => <div className={markdownTextCss.markdown} data-markdown-variant="normal">{children}</div>
    const rendered = roots.map(root => root === null ? null : wrap(renderSettledBlocks(root, context)))
    const footnotes = renderFootnoteSection(context)
    return { parts: rendered, footnotes: footnotes && wrap(footnotes) }
  }, [parts, labels, fileMentions])
}

/**
 * Streaming render state for one growing message: the incremental parser,
 * the frozen blocks' cached elements, and the reference/footnote state their
 * rendering consumed (footnote numbering assigned to frozen references is
 * final, so the tail continues from a copy of it each frame).
 */
class StreamingRenderer {
  private readonly parser = new IncrementalMarkdownParser(parseGfm)
  private generation = -1
  private frozenCount = 0
  private frozenElements: ReactNode[] = []
  private frozenTargets: ReferenceTargets = createReferenceTargets()
  private frozenFootnoteOrder: string[] = []
  private frozenFootnoteCounts = new Map<string, number>()
  private lastText: string | null = null
  private lastRendered: ReactNode[] = []

  /** @param labels - Localized Markdown chrome baked into cached elements; the owner replaces the renderer when it changes. */
  constructor(private readonly labels: MarkdownLabels) {}

  /**
   * Render the current accumulated text. Idempotent per text value, so React
   * may re-execute the calling render freely.
   * @param text - The full accumulated markdown source.
   * @returns Frozen elements, re-rendered tail, and the footnote section.
   */
  render(text: string): ReactNode[] {
    if (text === this.lastText) return this.lastRendered
    const { frozen, tail, generation } = this.parser.update(text)
    if (generation !== this.generation) {
      this.generation = generation
      this.frozenCount = 0
      this.frozenElements = []
      this.frozenTargets = createReferenceTargets()
      this.frozenFootnoteOrder = []
      this.frozenFootnoteCounts = new Map()
    }
    const newlyFrozen = frozen.slice(this.frozenCount)
    collectReferenceTargets(newlyFrozen.map(block => block.node), this.frozenTargets)
    // Targets visible this frame: everything frozen so far plus the current
    // tail parse — a newly frozen block's references resolved against the
    // same parse tree its definitions came from.
    const frameTargets: ReferenceTargets = {
      definitions: new Map(this.frozenTargets.definitions),
      footnotes: new Map(this.frozenTargets.footnotes),
    }
    collectReferenceTargets(tail.map(block => block.node), frameTargets)
    if (newlyFrozen.length > 0) {
      const frozenContext: MarkdownRenderContext = {
        streaming: true,
        labels: this.labels,
        targets: frameTargets,
        footnoteOrder: this.frozenFootnoteOrder,
        footnoteCounts: this.frozenFootnoteCounts,
      }
      // Separator newlines are cached alongside the elements so the
      // assembled children match the settled pipeline's block wrapping.
      const batch = [...this.frozenElements]
      for (const element of renderBlocks(newlyFrozen, frozenContext)) {
        if (batch.length > 0) batch.push('\n')
        batch.push(element)
      }
      this.frozenElements = batch
      this.frozenCount = frozen.length
    }
    const tailContext: MarkdownRenderContext = {
      streaming: true,
      labels: this.labels,
      targets: frameTargets,
      footnoteOrder: [...this.frozenFootnoteOrder],
      footnoteCounts: new Map(this.frozenFootnoteCounts),
    }
    const children = [...this.frozenElements]
    for (const element of renderBlocks(tail, tailContext)) {
      if (children.length > 0) children.push('\n')
      children.push(element)
    }
    const section = renderFootnoteSection(tailContext)
    if (section !== null) children.push('\n', section)
    this.lastText = text
    this.lastRendered = children
    return this.lastRendered
  }
}

/**
 * Render untrusted assistant-authored Markdown as semantic React elements.
 * @param props - Markdown source text preserved by the session projection;
 * `streaming` parses incrementally across chunks and highlights fences as
 * they grow (each fence re-tokenizes only appended text; TeX stays literal
 * until the finalize swap so incomplete formulae never flash errors);
 * `labels` forwards localized fence and footnote chrome — pass a
 * reference-stable object (memoized per locale revision), because a new
 * identity discards the streaming render cache mid-message.
 * Raw HTML stays literal, links are protocol-allowlisted, and only explicit
 * remote HTTPS image URLs load directly.
 */
export const MarkdownText = memo(function MarkdownText({ text, streaming = false, labels: suppliedLabels, fileMentions: suppliedFileMentions, variant = 'normal' }: {
  text: string
  variant?: 'normal' | 'compact'
  streaming?: boolean
  labels?: MarkdownLabels
  fileMentions?: MarkdownFileMentions
}) {
  const contextFileMentions = useContext(FileMentionsContext);
  const fileMentions = suppliedFileMentions ?? contextFileMentions;
  const defaults = useMarkdownLabels();
  const labels = suppliedLabels ?? defaults;
  const streamRef = useRef<StreamingRenderer | null>(null)
  const streamLabelsRef = useRef<MarkdownLabels>(labels)
  const children = useMemo(() => {
    if (!streaming) {
      streamRef.current = null
      const root = parseGfmWithMath(text)
      const targets = createReferenceTargets()
      collectReferenceTargets(root.children, targets)
      const context: MarkdownRenderContext = { streaming: false, labels, fileMentions, targets, footnoteOrder: [], footnoteCounts: new Map() }
      const blocks = renderSettledBlocks(root, context)
      const footnotes = renderFootnoteSection(context)
      return footnotes === null ? blocks : [...blocks, '\n', footnotes]
    }
    if (streamRef.current === null || streamLabelsRef.current !== labels) {
      streamRef.current = new StreamingRenderer(labels)
      streamLabelsRef.current = labels
    }
    return streamRef.current.render(text)
  }, [text, streaming, labels, fileMentions])
  return <div className={`${markdownTextCss.markdown} ${variant === 'compact' ? markdownTextCss.compact : ''}`} data-markdown-variant={variant}>{children}</div>
})
