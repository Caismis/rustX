import { Box3, Matrix4, Mesh, Vector3, Vector4, type BufferGeometry, type Intersection, type Plane, type Raycaster } from 'three';
import { GEOMETRY_LIMITS as L, requireGeometry as check } from './limits';

const block = 512 * 3;
type Range = { bounds: Box3; start: number; end: number; children?: Range[] };
const trees = new WeakMap<BufferGeometry, Range>();

export function* meshBounds(values: Float32Array, geometry?: BufferGeometry): Generator<void, Box3> {
  if (geometry?.index && geometry.index.count <= L.movingTriangles * 3) return yield* meshBounds(values);
  const indices = geometry?.index?.array;
  const count = indices?.length ?? values.length / 3;
  const leaves: Range[] = [];
  const bounds = new Box3();
  for (let start = 0; start < count; start += block) {
    const end = Math.min(start + block, count);
    let minX = Infinity, minY = Infinity, minZ = Infinity, maxX = -Infinity, maxY = -Infinity, maxZ = -Infinity;
    for (let i = start; i < end; i++) {
      const offset = (indices ? indices[i] : i) * 3;
      const x = values[offset], y = values[offset + 1], z = values[offset + 2];
      minX = Math.min(minX, x); minY = Math.min(minY, y); minZ = Math.min(minZ, z);
      maxX = Math.max(maxX, x); maxY = Math.max(maxY, y); maxZ = Math.max(maxZ, z);
    }
    const box = new Box3(new Vector3(minX, minY, minZ), new Vector3(maxX, maxY, maxZ));
    check(minX >= -L.coordinate && minY >= -L.coordinate && minZ >= -L.coordinate && maxX <= L.coordinate && maxY <= L.coordinate && maxZ <= L.coordinate);
    bounds.union(box);
    if (geometry && count > L.movingTriangles * 3) leaves.push({ bounds: box, start, end });
    if (end % (block * 32) === 0) yield;
  }
  if (geometry && leaves.length) {
    let level = leaves;
    while (level.length > 1) {
      const parents: Range[] = [];
      for (let i = 0; i < level.length; i += 16) {
        const children = level.slice(i, i + 16), box = new Box3();
        for (const child of children) box.union(child.bounds);
        parents.push({ bounds: box, start: children[0].start, end: children[children.length - 1].end, children });
      }
      level = parents;
    }
    trees.set(geometry, level[0]);
  }
  if (indices) return yield* meshBounds(values);
  return bounds;
}

export function matchingRanges(geometry: BufferGeometry, intersects: (bounds: Box3) => boolean) {
  const tree = trees.get(geometry);
  if (!tree) return;
  const ranges: { start: number; end: number }[] = [];
  function visit(node: Range) {
    if (!intersects(node.bounds)) return;
    if (node.children) { for (const child of node.children) visit(child); return; }
    const last = ranges.at(-1);
    if (last?.end === node.start) last.end = node.end;
    else ranges.push({ start: node.start, end: node.end });
  }
  visit(tree);
  return ranges;
}

export function sectionRanges(mesh: Mesh, plane: Plane) {
  if (!trees.has(mesh.geometry)) return;
  const { normal, constant } = plane;
  const { x, y, z, w } = new Vector4(normal.x, normal.y, normal.z, constant)
    .applyMatrix4(mesh.matrixWorld.clone().transpose());
  return matchingRanges(mesh.geometry, ({ min, max }) => {
    const a = x * (x < 0 ? min.x : max.x), b = y * (y < 0 ? min.y : max.y), c = z * (z < 0 ? min.z : max.z);
    const margin = 8 * 2 ** -23 * (Math.abs(a) + Math.abs(b) + Math.abs(c) + Math.abs(w));
    return a + b + c + w >= -margin;
  });
}

function raycastRanges(this: Mesh, raycaster: Raycaster, hits: Intersection[]) {
  const geometry = this.geometry, { start, count } = geometry.drawRange;
  const ray = raycaster.ray.clone().applyMatrix4(new Matrix4().copy(this.matrixWorld).invert());
  const ranges = matchingRanges(geometry, box => ray.intersectsBox(box));
  if (!ranges || ranges.length * geometry.groups.length > L.drawCalls) return Mesh.prototype.raycast.call(this, raycaster, hits);
  try {
    for (const range of ranges) {
      const first = Math.max(range.start, start), end = Math.min(range.end, start + count);
      if (end <= first) continue;
      geometry.setDrawRange(first, end - first);
      Mesh.prototype.raycast.call(this, raycaster, hits);
    }
  } finally { geometry.setDrawRange(start, count); }
}

export function enableRangePicking(mesh: Mesh) {
  if (trees.has(mesh.geometry) && mesh.raycast === Mesh.prototype.raycast) mesh.raycast = raycastRanges;
}
