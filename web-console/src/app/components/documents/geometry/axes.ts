import { Quaternion, Vector3, type Camera } from 'three';
import type { StandardView } from './viewport';
import { geometryPreviewCss } from './geometryPreviewCss';

export type GeometryAxis = 'X' | 'Y' | 'Z';
type AxisView = Exclude<StandardView, 'isometric'>;
export type AxisLabels = Record<AxisView | 'axes', string>;
const directions = { X: [1, 0, 0], Y: [0, 1, 0], Z: [0, 0, 1] } as const satisfies Record<GeometryAxis, readonly [number, number, number]>;
const hitRadius = 12, headLength = 14, headHalfWidth = 7;

/** The three projected arrows are both the orientation indicator and its
 * controls. Dragging anywhere on the gizmo orbits, as in Blender. */
export function createAxisNavigation(container: HTMLElement, labels: AxisLabels, views: Record<GeometryAxis, { positive: AxisView; negative: AxisView }>, actions: {
  navigate(view: StandardView): void;
  orbitStart(): void; orbit(dx: number, dy: number): void; orbitEnd(): void;
}) {
  const ns = 'http://www.w3.org/2000/svg', element = document.createElementNS(ns, 'svg'), disc = document.createElementNS(ns, 'circle');
  element.classList.add(...geometryPreviewCss.axes.split(' ')); element.setAttribute('role', 'group'); element.dataset.geometryAxisIndicator = '';
  element.style.touchAction = 'none'; disc.classList.add(...geometryPreviewCss.axisDrag.split(' '));
  const discTitle = document.createElementNS(ns, 'title'); disc.append(discTitle); element.append(disc);
  let disposed = false;
  const axes = (Object.keys(directions) as GeometryAxis[]).map(axis => {
    const endpoint = { axis, direction: directions[axis], ...views[axis] };
    const group = document.createElementNS(ns, 'g'), shaft = document.createElementNS(ns, 'path'), head = document.createElementNS(ns, 'path');
    const pole = document.createElementNS(ns, 'circle'), hit = document.createElementNS(ns, 'circle'), title = document.createElementNS(ns, 'title');
    group.classList.add(...geometryPreviewCss.axisControl.split(' ')); group.setAttribute('role', 'button'); group.setAttribute('tabindex', '0'); group.dataset.axis = endpoint.axis;
    shaft.classList.add(...geometryPreviewCss.axisShaft.split(' ')); head.classList.add(...geometryPreviewCss.axisHead.split(' ')); pole.classList.add(...geometryPreviewCss.axisPole.split(' ')); hit.classList.add(...geometryPreviewCss.axisHit.split(' '));
    pole.setAttribute('r', String(headHalfWidth)); hit.setAttribute('r', String(hitRadius));
    const control = { ...endpoint, group, shaft, head, pole, hit, title, next: endpoint.positive };
    const activate = () => {
      if (disposed) return;
      const view = control.next;
      control.next = view === endpoint.positive ? endpoint.negative : endpoint.positive;
      name(control); actions.navigate(view);
    };
    group.addEventListener('pointerdown', event => { event.stopPropagation(); group.focus({ preventScroll: true }); });
    group.addEventListener('click', event => { event.stopPropagation(); activate(); });
    group.addEventListener('keydown', event => { if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); event.stopPropagation(); activate(); } });
    group.append(title, shaft, head, pole, hit); element.append(group); return control;
  });
  function name(control: typeof axes[number]) {
    control.group.dataset.geometryAxis = control.next;
    control.group.setAttribute('aria-label', labels[control.next]); control.title.textContent = labels[control.next];
  }
  function relabel(value: AxisLabels) {
    labels = value; element.setAttribute('aria-label', labels.axes); discTitle.textContent = labels.axes; axes.forEach(name);
  }
  // A press becomes a drag past four CSS pixels. The drag owns its release,
  // so the arrow under the pointer is not also activated.
  const owner = container.ownerDocument;
  let drag: { id: number; x: number; y: number; started: boolean } | undefined, dragged = false;
  const press = (event: PointerEvent) => {
    if (disposed || drag || !event.isPrimary || event.button !== 0) return;
    drag = { id: event.pointerId, x: event.clientX, y: event.clientY, started: false }; dragged = false;
    owner.addEventListener('pointermove', move, true); owner.addEventListener('pointerup', release, true); owner.addEventListener('pointercancel', release, true); owner.defaultView?.addEventListener('blur', stop);
  };
  const move = (event: PointerEvent) => {
    if (event.pointerId !== drag?.id) return;
    // A release outside the owner window can arrive only as a buttonless move.
    if (!(event.buttons & 1)) { stop(); return; }
    const dx = event.clientX - drag.x, dy = event.clientY - drag.y;
    if (!drag.started) { if (dx ** 2 + dy ** 2 <= 16) return; drag.started = true; actions.orbitStart(); }
    drag.x = event.clientX; drag.y = event.clientY; actions.orbit(dx, dy);
  };
  const stop = () => {
    owner.removeEventListener('pointermove', move, true); owner.removeEventListener('pointerup', release, true); owner.removeEventListener('pointercancel', release, true); owner.defaultView?.removeEventListener('blur', stop);
    const started = drag?.started; drag = undefined;
    if (started) { dragged = true; actions.orbitEnd(); }
  };
  const release = (event: PointerEvent) => { if (event.pointerId === drag?.id) stop(); };
  element.addEventListener('pointerdown', press, true);
  element.addEventListener('click', event => { if (dragged) { dragged = false; event.stopPropagation(); } }, true);
  relabel(labels); container.append(element);
  return {
    element, relabel,
    /** Ends a press or drag, as a release would. */
    cancel: stop,
    get focusedAxis() { return disposed ? undefined : axes.find(control => control.group === container.ownerDocument.activeElement)?.axis; },
    focusAxis(axis: GeometryAxis) { if (!disposed) axes.find(control => control.axis === axis)?.group.focus({ preventScroll: true }); },
    update(camera: Camera, side: number) {
      element.style.width = `${side}px`; element.style.height = `${side}px`;
      element.setAttribute('viewBox', `0 0 ${side} ${side}`); element.style.display = side < 108 ? 'none' : '';
      disc.setAttribute('cx', String(side / 2)); disc.setAttribute('cy', String(side / 2)); disc.setAttribute('r', String(side / 2));
      const center = side / 2, radius = Math.max(14, center - 14), rotation = camera.getWorldQuaternion(new Quaternion());
      const facing = new Vector3(0, 0, 1).applyQuaternion(rotation), inverse = rotation.invert();
      const projected = axes.map(control => {
        const direction = new Vector3(...control.direction), point = direction.clone().applyQuaternion(inverse);
        control.next = facing.dot(direction) > 1 - 1e-8 ? control.negative : control.positive; name(control);
        const magnitude = Math.hypot(point.x, point.y), pole = magnitude * radius < 1;
        return { control, pole, ux: pole ? 0 : point.x / magnitude, uy: pole ? 0 : -point.y / magnitude, length: magnitude * radius };
      }).sort((a, b) => a.length - b.length);
      const placed: { x: number; y: number }[] = [];
      function place(index: number): boolean {
        if (index === projected.length) return true;
        const { pole, ux, uy, length } = projected[index];
        for (const distance of pole ? [0] : [Math.max(26, length), radius, 14]) {
          const point = { x: ux * distance, y: uy * distance };
          if (placed.some(other => Math.hypot(point.x - other.x, point.y - other.y) < 26 - 1e-6)) continue;
          placed.push(point);
          if (place(index + 1)) return true;
          placed.pop();
        }
        return false;
      }
      place(0);
      for (const [index, { control, pole, ux, uy, length }] of projected.entries()) {
        const point = placed[index] ?? { x: ux * length, y: uy * length }, x = center + point.x, y = center + point.y;
        for (const circle of [control.hit, control.pole]) { circle.setAttribute('cx', String(x)); circle.setAttribute('cy', String(y)); }
        control.pole.style.display = pole ? '' : 'none'; control.shaft.style.display = control.head.style.display = pole ? 'none' : '';
        const baseX = x - ux * headLength, baseY = y - uy * headLength;
        control.shaft.setAttribute('d', `M${center},${center}L${baseX},${baseY}`);
        control.head.setAttribute('d', `M${x},${y}L${baseX - uy * headHalfWidth},${baseY + ux * headHalfWidth}L${baseX + uy * headHalfWidth},${baseY - ux * headHalfWidth}Z`);
      }
    },
    dispose() { disposed = true; drag = undefined; stop(); element.remove(); },
  };
}
