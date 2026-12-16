/* Copyright (c) 2026 DeepSeek. MIT. Source-derived; see PROVENANCE.md. */
import { useId, type KeyboardEvent, type MouseEvent, type ReactNode } from 'react'
import { blockCss } from '../agent/blockCss'
import clsx from 'clsx'
import { IconChevronDownOutline14, IconChevronUpOutline14 } from './icons/index.tsx'
import { TextShimmer } from './TextShimmer'

/** Shared 24px disclosure chrome for compact flow rows. */
export interface DisclosureRowProps {
  icon: ReactNode
  title: string
  open: boolean
  expandable: boolean
  onToggle: () => void
  /** Animate only header text while its owning operation is running. */
  running?: boolean
  /** Makes the complete title row the disclosure target. */
  expandOnRowClick?: boolean | undefined
  hasInteractiveSummary?: boolean
  /** Replaces the collapsed icon with a chevron while the row is hovered. */
  previewChevron?: boolean | undefined
  /** Keeps `collapsedContent` inline while open. */
  keepContentWhenOpen?: boolean | undefined
  collapsedContent?: ReactNode
  children?: ReactNode
  className?: string | undefined
}

/**
 * Render one disclosure header and its controlled expanded content.
 * @param props - Visual content, controlled state, and interaction policy.
 * @returns the disclosure row.
 */
export function DisclosureRow({
  icon,
  title,
  open,
  expandable,
  onToggle,
  running = false,
  expandOnRowClick = false,
  hasInteractiveSummary = false,
  previewChevron = expandable,
  keepContentWhenOpen = false,
  collapsedContent,
  children,
  className,
}: DisclosureRowProps) {
  const contentId = useId()
  const rowExpands = expandable && expandOnRowClick
  const rowIsButton = rowExpands && !hasInteractiveSummary
  const toggleFromLeading = (event: MouseEvent<HTMLButtonElement>) => {
    event.stopPropagation()
    onToggle()
  }
  const toggleFromKeyboard = (event: KeyboardEvent<HTMLDivElement>) => {
    if (!rowExpands || (event.key !== 'Enter' && event.key !== ' ')) return
    event.preventDefault()
    onToggle()
  }
  const collapsedLeading = previewChevron
    ? (
      <>
        <span className="inline-flex opacity-100 transition-opacity duration-100 motion-reduce:transition-none group-focus-visible/dr:opacity-0 group-has-[:focus-visible]/dr:opacity-0 group-hover/dr:opacity-0">{icon}</span>
        <IconChevronDownOutline14 className="absolute inset-0 m-auto opacity-0 transition-opacity duration-100 motion-reduce:transition-none group-focus-visible/dr:opacity-100 group-has-[:focus-visible]/dr:opacity-100 group-hover/dr:opacity-100" />
      </>
    )
    : icon
  const leading = open
    ? <IconChevronUpOutline14 />
    : collapsedLeading

  return (
    <div className={clsx('flex flex-col w-full min-w-0', className)} data-open={open || undefined}>
      <div className="flex items-center min-w-0 data-[has-accessory]:gap-[8px] data-[has-accessory]:[&_[data-disclosure-row]]:flex-[0_1_auto]" data-disclosure-header>
      <div
        className={clsx(blockCss.row, blockCss.rowText, 'group/dr flex-auto relative overflow-hidden transition-colors duration-100 motion-reduce:transition-none data-[expandable]:cursor-pointer focus-visible:text-foreground focus-visible:[outline:2px_solid_var(--primary)] focus-visible:-outline-offset-2 focus-visible:rounded-sm data-[expandable]:hover:text-foreground')}
        data-disclosure-row
        data-expandable={rowExpands || undefined}
        role={rowIsButton ? 'button' : undefined}
        tabIndex={rowIsButton ? 0 : undefined}
        aria-expanded={rowIsButton ? open : undefined}
        aria-controls={rowIsButton ? contentId : undefined}
        onClick={rowExpands ? onToggle : undefined}
        onKeyDown={rowIsButton ? toggleFromKeyboard : undefined}
      >
        {expandable && !rowIsButton ? (
          <button
            type="button"
            className={clsx(blockCss.leading, 'p-0 border-none bg-none [color:inherit] cursor-pointer after:absolute after:inset-y-0 after:my-auto after:left-0 after:size-6 focus-visible:-outline-offset-2')}
            aria-expanded={open}
            aria-label={title}
            aria-controls={contentId}
            onClick={toggleFromLeading}
          >
            {leading}
          </button>
        ) : (
          <span className={blockCss.leading}>
            {leading}
          </span>
        )}
        <TextShimmer active={running} className="flex-auto min-w-0">
        <TextShimmer className="shrink-0 max-w-full truncate font-normal">{title}</TextShimmer>
        {(keepContentWhenOpen || !open) && collapsedContent}
        </TextShimmer>
      </div>
      </div>
      <div id={contentId} hidden={!open}>{open && children}</div>
    </div>
  )
}
