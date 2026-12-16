/* Copyright (c) 2026 DeepSeek. MIT. Source port; see PROVENANCE.md. */
import { useLayoutEffect, useRef } from 'react'
import type { ReactNode } from 'react'
import { dockkitCss } from './dockkitCss';

function markClipped(element: HTMLElement): void {
  // Sub-pixel widths: the text counts as clipped past one whole pixel.
  if (element.scrollWidth > element.clientWidth + 1) element.dataset.dockkitTabClipped = ''
  else delete element.dataset.dockkitTabClipped
}

/** The title span of a strip chip or a floating panel's header chip. */
export function TabTitle({ children }: { readonly children: ReactNode }): ReactNode {
  const span = useRef<HTMLSpanElement | null>(null)
  useLayoutEffect(() => {
    /* v8 ignore next -- the span is rendered unconditionally. */
    if (span.current !== null) markClipped(span.current)
  })
  useLayoutEffect(() => {
    const element = span.current
    /* v8 ignore next -- the span is rendered unconditionally. */
    if (element === null || typeof ResizeObserver === 'undefined') return undefined
    const observer = new ResizeObserver(() => { markClipped(element) })
    observer.observe(element)
    return () => { observer.disconnect() }
  }, [])
  return <span ref={span} className={dockkitCss.tabTitle} data-dockkit-tab-title>{children}</span>
}
