// @vitest-environment node
import { expect, it } from 'vitest';
import { BufferAttribute, BufferGeometry, Group, Mesh, MeshStandardMaterial, PlaneGeometry, Raycaster, Vector3 } from 'three';
import { disposeScene, validateScene } from '../src/app/components/documents/geometry/scene-resources';
import { pickGeometry } from '../src/app/components/documents/geometry/section';

it.each([false, true])('picks retained triangles on transformed, repeated surfaces (indexed %s)', indexed => {
  const plane = new PlaneGeometry(4, 4, 112, 112);
  const geometry = indexed ? plane : plane.toNonIndexed();
  const material = new MeshStandardMaterial(), front = new Mesh(geometry, material), back = new Mesh(geometry, material);
  const root = new Group(); root.add(front, back);
  front.position.z = 1; back.scale.set(-2, 3, 1); back.rotation.z = .4;
  root.updateMatrixWorld(true);
  const ray = new Raycaster(new Vector3(.23, .37, 4), new Vector3(0, 0, -1));
  const retained = (point: Vector3) => point.z < .5;
  const expected = pickGeometry(root, ray, retained)!;
  expect(expected.object).toBe(back);
  validateScene([root]);
  expect(pickGeometry(root, ray, () => true)?.object).toBe(front);
  expect(pickGeometry(root, ray, retained)).toEqual(expected);
  expect(geometry.drawRange).toEqual({ start: 0, count: Infinity });
  back.visible = false;
  expect(pickGeometry(root, ray, retained)).toBeUndefined();
  disposeScene([root]); if (!indexed) plane.dispose();
});

it('keeps unused positions in indexed bounds and rejects non-finite values in the last block', () => {
  const positions = new Float32Array([0,0,0, 1,0,0, 0,1,0, 9,9,9]);
  const geometry = new BufferGeometry().setAttribute('position', new BufferAttribute(positions, 3));
  geometry.setIndex(new BufferAttribute(Uint32Array.from({ length: 75_003 }, (_, i) => i % 3), 1));
  const mesh = new Mesh(geometry, new MeshStandardMaterial());
  expect(validateScene([mesh]).max.toArray()).toEqual([9,9,9]);
  positions[11] = NaN;
  expect(() => validateScene([mesh])).toThrow('invalid');
  disposeScene([mesh]);
});
