import type { Locator } from '@playwright/test';

/** Let the browser convert CSS colors to sRGB and composite translucent backgrounds. */
export function textContrast(elements: Locator) {
  return elements.evaluateAll(nodes => {
    const ctx = document.createElement('canvas').getContext('2d', { willReadFrequently: true })!;
    function paint(color: string) {
      ctx.fillStyle = color;
      ctx.fillRect(0, 0, 1, 1);
    }
    function luminance() {
      const [r, g, b] = Array.from(ctx.getImageData(0, 0, 1, 1).data, byte => {
        const v = byte / 255;
        return v <= .04045 ? v / 12.92 : ((v + .055) / 1.055) ** 2.4;
      });
      return .2126 * r + .7152 * g + .0722 * b;
    }
    return nodes.map(node => {
      paint('white');
      const backgrounds = [];
      for (let parent: Element | null = node; parent; parent = parent.parentElement) backgrounds.push(getComputedStyle(parent).backgroundColor);
      backgrounds.reverse().forEach(paint);
      const background = luminance();
      paint(getComputedStyle(node).color);
      const text = luminance();
      return { text, background, ratio: (Math.max(text, background) + .05) / (Math.min(text, background) + .05) };
    });
  });
}
