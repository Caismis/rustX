import type { ReactNode } from 'react';
import { useReactFlow, useViewport } from '@xyflow/react';
import clsx from 'clsx';
import { useTranslation } from '../../../../locale/react';
import { Menu, MenuCheckboxItem, MenuItem, MenuPopup, MenuSeparator, MenuTrigger } from '@/components/ui/menu';
import { IconMinus, IconPlus } from '../icons';
import { editorCss } from './editorCss';

/** Shared canvas chrome for the Workflow editor and other React Flow canvases: tool rail buttons and the zoom control. */
export function CanvasTool({ label, active, disabled, onClick, children }: { label: string; active?: boolean; disabled?: boolean; onClick: () => void; children: ReactNode }) {
  return <button type="button" className={clsx(editorCss.tool, active && editorCss.toolActive)} aria-pressed={active} aria-label={label} title={label} disabled={disabled} onClick={onClick}>{children}</button>;
}
export function CanvasZoom({ minimap, toggleMinimap, fitPadding = 0.15 }: { minimap: boolean; toggleMinimap: () => void; fitPadding?: number }) {
  const tx = useTranslation(), flow = useReactFlow(), { zoom } = useViewport();
  return <div className={editorCss.zoom} role="group" aria-label={tx('workflows:canvas.zoom')}>
    <button type="button" aria-label={tx('workflows:canvas.zoom-out')} title={tx('workflows:canvas.zoom-out')} onClick={() => void flow.zoomOut({ duration: 120 })}><IconMinus size={13} /></button>
    <Menu modal={false}>
      <MenuTrigger className={editorCss.zoomLevel} aria-label={tx('workflows:canvas.zoom')}>{Math.round(zoom * 100)}%</MenuTrigger>
      <MenuPopup side="top" align="end" sideOffset={6} className={editorCss.zoomMenu}>
        {[2, 1, 0.75, 0.5, 0.25].map(level => <MenuItem key={level} className={editorCss.zoomItem} onClick={() => void flow.zoomTo(level, { duration: 120 })}>{`${level * 100}%`}</MenuItem>)}
        <MenuSeparator className={editorCss.zoomSeparator} />
        <MenuItem className={editorCss.zoomItem} onClick={() => void flow.fitView({ padding: fitPadding, maxZoom: 1, duration: 150 })}>{tx('workflows:canvas.fit')}</MenuItem>
        <MenuSeparator className={editorCss.zoomSeparator} />
        <MenuCheckboxItem className={editorCss.zoomItem} checked={minimap} onCheckedChange={toggleMinimap}>{tx('workflows:canvas.minimap')}</MenuCheckboxItem>
      </MenuPopup>
    </Menu>
    <button type="button" aria-label={tx('workflows:canvas.zoom-in')} title={tx('workflows:canvas.zoom-in')} onClick={() => void flow.zoomIn({ duration: 120 })}><IconPlus size={13} /></button>
  </div>;
}
