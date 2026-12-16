/* Copyright (c) 2026 DeepSeek. MIT. Source port; see PROVENANCE.md. */
import { Children, useEffect, useRef } from 'react'
import type { ReactNode } from 'react'
import { focusWithoutRing, IconCloseOutlineRegular, modalSelector, observeComposition } from '../primitives'
import type { DockLabels } from '../contract/adapter.ts'
import { dockkitCss } from './dockkitCss';
import { Popover, PopoverPopup } from '@/components/ui/popover'

const MENU_GAP = 4

/** What the menu offers, where it anchors, and how it closes. */
export interface TabMenuProps {
  readonly labels: DockLabels
  /** The control that opened the menu; the menu hangs below its left edge. */
  readonly anchor: HTMLElement
  /** Close the tab; `undefined` removes the kit's item, leaving the extras only. */
  readonly onClose: (() => void) | undefined
  /** Dismiss without acting. */
  readonly onDismiss: () => void
  /** Embedder items, rendered after the kit's own; absent means none. */
  readonly extras: ReactNode
}

/** The actions menu body, anchored to the control that opened it. */
export function TabMenu({ labels, anchor, onClose, onDismiss, extras }: TabMenuProps): ReactNode {
  const self = useRef<HTMLDivElement | null>(null)
  const anchorRef = useRef<HTMLElement>(anchor)
  anchorRef.current = anchor
  const hasItems = onClose !== undefined || Children.toArray(extras).some(item => item !== '')

  useEffect(() => {
    const menu = self.current
    /* v8 ignore next -- the ref is attached by effect time: the menu renders unconditionally. */
    if (menu === null) return undefined
    const document = menu.ownerDocument
    const composition = observeComposition(document)
    const onKeyDown = (event: KeyboardEvent): void => {
      if (event.key !== 'Escape') return
      if (composition.guards(event) || event.defaultPrevented || event.ctrlKey || event.altKey || event.metaKey || event.shiftKey) return
      const top = [...document.querySelectorAll(modalSelector)].at(-1)
      if (top !== menu) return
      event.preventDefault()
      event.stopPropagation()
      if (event.repeat) return
      const restoreFocus = menu.contains(document.activeElement)
      onDismiss()
      if (restoreFocus) focusWithoutRing(anchor)
    }
    document.addEventListener('keydown', onKeyDown, true)
    return () => {
      composition.dispose()
      document.removeEventListener('keydown', onKeyDown, true)
    }
  }, [anchor, onDismiss, hasItems])

  if (!hasItems) return null
  return (
    <Popover open onOpenChange={(next) => { if (!next) onDismiss() }}>
      <PopoverPopup
        className={dockkitCss.menu}
        ref={self}
        role="menu"
        data-dockkit-tab-menu
        anchor={anchorRef}
        positionMethod="fixed"
        side="bottom"
        align="start"
        sideOffset={MENU_GAP}
        collisionPadding={MENU_GAP}
        initialFocus={false}
        finalFocus={() => {
          const active = document.activeElement
          const inMenu = active instanceof HTMLElement && self.current?.contains(active) === true
          const released = active === document.body || active === document.documentElement
          if (!inMenu && !released) return false
          const target = anchorRef.current
          if (target?.isConnected) focusWithoutRing(target)
          return false
        }}
        onPointerDown={(event) => { event.stopPropagation() }}
        onClick={(event) => { event.stopPropagation() }}
      >
        {onClose !== undefined && (
          <button type="button" role="menuitem" className={dockkitCss.menuItem} data-dockkit-menu-close onClick={onClose}>
            <span className={dockkitCss.menuItemIcon} aria-hidden="true"><IconCloseOutlineRegular size={14} /></span>
            <span className={dockkitCss.menuItemLabel}>{labels.closeTab}</span>
          </button>
        )}
        {/* Embedder items last: the kit's own item is the same in every menu, so
            a reader looks for it in the same place every time. */}
        {extras}
      </PopoverPopup>
    </Popover>
  )
}
