import { Vector3 } from 'three';
import type { GeometryAxis } from './axes';
import type { StandardView } from './viewport';

export type UpAxis = 'y' | 'z';
type AxisView = Exclude<StandardView, 'isometric'>;

/** Presentation convention only. Source coordinates, bounds, properties and
 * section axes stay as admitted. glTF declares +Y up and +Z front. Engineering
 * formats use Blender's +Z up, where Front looks along +Y. */
const conventions = {
  y: { up: [0, 1, 0], front: [0, 0, 1] },
  z: { up: [0, 0, 1], front: [0, -1, 0] },
} as const satisfies Record<UpAxis, { up: readonly number[]; front: readonly number[] }>;

export function viewFrame(axis: UpAxis) {
  // Subtracting from zero never yields negative zero in persisted vectors.
  const flip = (vector: Vector3) => new Vector3().sub(vector);
  const up = new Vector3(...conventions[axis].up), front = new Vector3(...conventions[axis].front), right = new Vector3(1, 0, 0);
  /** Eye direction from the target for each view. */
  const directions: Record<StandardView, Vector3> = {
    isometric: front.clone().add(right).add(up), front, back: flip(front),
    right, left: flip(right), top: up, bottom: flip(up),
  };
  const opposites: Record<AxisView, AxisView> = { front: 'back', back: 'front', right: 'left', left: 'right', top: 'bottom', bottom: 'top' };
  const views = Object.keys(opposites) as AxisView[];
  const axisView = (unit: Vector3) => views.find(view => directions[view].equals(unit))!;
  return {
    up, directions, opposites,
    /** Pole views keep Front at the bottom of the screen, as in Blender. */
    viewUp: (view: StandardView) => (view === 'top' ? flip(front) : view === 'bottom' ? front : up).clone(),
    /** Views looking from each positive and negative source axis. */
    axisViews: Object.fromEntries((['X', 'Y', 'Z'] as const).map((name, index) => {
      const unit = new Vector3().setComponent(index, 1);
      return [name, { positive: axisView(unit), negative: axisView(flip(unit)) }];
    })) as Record<GeometryAxis, { positive: AxisView; negative: AxisView }>,
    /** The axis view the eye direction already matches, if any. */
    aligned(direction: Vector3) {
      const unit = direction.clone().normalize();
      return views.find(view => directions[view].dot(unit) > 1 - 1e-9);
    },
  };
}
export type ViewFrame = ReturnType<typeof viewFrame>;
