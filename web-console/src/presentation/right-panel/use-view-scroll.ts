import { useCallback, useLayoutEffect, useRef, type UIEvent } from 'react';

/** Restores only this document's scrollport. Conversation scrolling belongs to ChatViewport. */
export function useViewScroll<T extends HTMLElement = HTMLDivElement>(top: number, left: number, save: (top: number, left: number) => void, ready: unknown, firstLine?: number) {
  const previousLine = useRef(firstLine);
  const scrollport = useRef<T | null>(null);
  const clampedRestore = useRef(false);
  const retained = useRef({ top, left, save });
  retained.current = { top, left, save };
  const restore = useCallback(() => {
    const node = scrollport.current;
    if (!node) return;
    node.scrollTop = retained.current.top;
    node.scrollLeft = retained.current.left;
    clampedRestore.current = node.scrollTop !== retained.current.top || node.scrollLeft !== retained.current.left;
  }, []);
  useLayoutEffect(() => {
    if (firstLine !== undefined) {
      if (previousLine.current !== undefined && previousLine.current !== firstLine) {
        retained.current.top = 0;
        retained.current.save(0, retained.current.left);
      }
      previousLine.current = firstLine;
    }
    restore();
  }, [ready, restore, firstLine]);
  useLayoutEffect(() => {
    const node = scrollport.current; if (!node) return;
    const userIntent = () => { if (clampedRestore.current) retained.current.save(node.scrollTop, node.scrollLeft); clampedRestore.current = false; };
    node.addEventListener('wheel', userIntent, { passive: true }); node.addEventListener('pointerdown', userIntent); node.addEventListener('keydown', userIntent);
    return () => { node.removeEventListener('wheel', userIntent); node.removeEventListener('pointerdown', userIntent); node.removeEventListener('keydown', userIntent); };
  }, [ready]);
  const onPosition = (node: HTMLElement) => { if (!clampedRestore.current) retained.current.save(node.scrollTop, node.scrollLeft); };
  return {
    ref: scrollport,
    onScroll: (event: UIEvent<HTMLElement>) => onPosition(event.currentTarget), onPosition,
    restore,
  };
}
