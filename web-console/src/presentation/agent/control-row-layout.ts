/* Copyright (c) 2026 DeepSeek. MIT. Adapted source; see PROVENANCE.md. */
/** Content-sized model collapse for the composer's two control groups. */

/**
 * Show the model label in full when the controls share a line. Otherwise the
 * label truncates to the space left, at most 45% of the row, while at least
 * half of it fits, and collapses to its icon below that. Wrapping remains
 * available when even the icon cannot fit. The model seat consumes the row's
 * inherited display and width variables. Content and font notifications measure
 * synchronously; resize deliveries coalesce before the next paint so changing a
 * measured child cannot reenter its observer.
 * @param row - Composer control row with its leading and trailing groups.
 * @returns Disconnect the layout observers and font listener.
 */
export function observeControlRow(row: HTMLElement): () => void {
  const measure = (): void => {
    // Always measure expanded demand, including text changed while collapsed.
    row.removeAttribute('data-model-compact')
    row.style.removeProperty('--dsh-composer-model-max')
    const style = getComputedStyle(row)
    const available = row.getBoundingClientRect().width
      - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight)
    const widths = Array.from(row.children, child => child.getBoundingClientRect().width)
      .filter(width => width > 0)
    const needed = widths.reduce((sum, width) => sum + width, 0)
      + Math.max(0, widths.length - 1) * parseFloat(style.columnGap)
    if (needed <= available) return
    const model = row.querySelector('[data-model-select]')?.getBoundingClientRect().width ?? 0
    const room = Math.floor(Math.min(model - (needed - available), available * 0.45))
    if (room >= model / 2) row.style.setProperty('--dsh-composer-model-max', `${room}px`)
    else row.setAttribute('data-model-compact', '')
  }
  let frame: number | undefined
  const resize = new ResizeObserver(() => {
    frame ??= requestAnimationFrame(() => { frame = undefined; measure() })
  })
  resize.observe(row)
  for (const child of row.children) resize.observe(child)
  const mutation = new MutationObserver(measure)
  mutation.observe(row, {
    subtree: true, childList: true, characterData: true,
    attributes: true, attributeFilter: ['hidden'],
  })
  const fonts = document.fonts
  fonts.addEventListener('loadingdone', measure)
  measure()
  return () => {
    if (frame !== undefined) cancelAnimationFrame(frame)
    resize.disconnect()
    mutation.disconnect()
    fonts.removeEventListener('loadingdone', measure)
  }
}
