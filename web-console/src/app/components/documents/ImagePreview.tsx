/* Copyright (c) 2026 DeepSeek. MIT. ImageBody presentation adapted; see PROVENANCE.md. */
import { useCallback, useEffect, useRef, useState } from 'react';
import { useTranslation } from '../../../locale/react';
import { ZoomViewport, zoomSurfaceClass } from '../workbench-documents/zoom/ZoomViewport';
import type { PreviewViewStateProps } from '../../../presentation/right-panel/preview-view-state';
import { bindImagePan } from './image-pan';
import { LoadingIndicator } from '../../../presentation/primitives/LoadingIndicator';
import { useViewScroll } from '../../../presentation/right-panel/use-view-scroll';
import { decodeText, encodeText } from '../workbench-documents/bytes';

// Keep authored SVG in the browser's isolated image decoder, outside the app DOM and origin.
export function svgImageUrl(bytes: Uint8Array<ArrayBuffer>) {
  return `data:image/svg+xml;base64,${encodeText(decodeText(bytes))}`;
}
export function ImagePreview({ url, name, signal, decodeError, viewState, onViewStateChange }: PreviewViewStateProps & { url: string; name: string; signal: AbortSignal; decodeError: () => void }) {
  const image = useRef<HTMLImageElement>(null);
  useEffect(() => image.current ? bindImagePan(image.current) : undefined, [url]);
  const tx = useTranslation(), [metadata, setMetadata] = useState<{ url: string; width: number }>();
  const width = metadata?.url === url ? metadata.width : undefined;
  const scroll = useViewScroll<HTMLElement>(viewState.bodyScrollTop ?? 0, viewState.bodyScrollLeft ?? 0, (bodyScrollTop, bodyScrollLeft) => onViewStateChange({ bodyScrollTop, bodyScrollLeft }), width);
  const attach = useCallback((node: HTMLElement | null) => {
    scroll.ref.current = node;
    if (node) { scroll.restore(); node.onscroll = () => scroll.onPosition(node); }
  }, []);
  return <ZoomViewport preference={viewState.imageZoom ?? { kind: 'fit-width' }} intrinsicWidth={width} horizontalInset={24} signal={signal} scrollportRef={attach}
    onPreference={imageZoom => onViewStateChange({ imageZoom })} labels={{ controls: tx('artifacts:document.zoom'), menu: tx('artifacts:document.zoom'), out: tx('artifacts:workbench.zoom-out'), into: tx('artifacts:workbench.zoom-in'), fitWidth: tx('artifacts:workbench.fit-width'), value: percent => `${percent}%` }}>
    <div className="flex box-border w-full min-w-full h-max min-h-full p-[12px] [font-family:var(--font-sans,sans-serif)] whitespace-normal [&:has([data-document-loading])]:h-full" data-image-preview>{width === undefined && <LoadingIndicator label={tx('artifacts:workbench.loading')}/>}<div className={`block flex-none max-w-none m-auto [&[hidden]]:hidden ${zoomSurfaceClass}`} hidden={width === undefined} data-document-zoom-surface style={{ '--document-zoom-width': `${width ?? 0}px` } as import('react').CSSProperties}><img ref={image} key={url} src={url} alt={name} decoding="async" referrerPolicy="no-referrer" onError={decodeError} onLoad={event => { setMetadata({ url, width: event.currentTarget.naturalWidth }); scroll.restore(); }} className="block w-full max-w-none h-auto max-h-none rounded-md select-none data-[pan=available]:cursor-grab data-[pan=active]:cursor-grabbing"/></div></div>
  </ZoomViewport>;
}
