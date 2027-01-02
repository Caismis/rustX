// @vitest-environment node
import { expect, it } from 'vitest';
import { StlStreamDecoder } from '../src/app/components/documents/geometry/stl-stream';

function tiles() {
  const width = 401, height = 417, count = width * height * 2;
  const bytes = new Uint8Array(84 + count * 50), view = new DataView(bytes.buffer);
  view.setUint32(80, count, true);
  let offset = 84;
  for (let y = 0; y < height; y++) for (let x = 0; x < width; x++) {
    for (const triangle of [[x,y, x+1,y, x,y+1], [x+1,y, x+1,y+1, x,y+1]]) {
      view.setFloat32(offset + 8, 1, true);
      for (let i = 0; i < 3; i++) {
        view.setFloat32(offset + 12 + i * 12, triangle[i * 2], true);
        view.setFloat32(offset + 16 + i * 12, triangle[i * 2 + 1], true);
      }
      offset += 50;
    }
  }
  return { bytes, view, width, height };
}
function decode(bytes: Uint8Array<ArrayBuffer>) {
  const decoder = new StlStreamDecoder(bytes.length);
  for (let offset = 0; offset < bytes.length; offset += 131071) decoder.chunk(bytes.subarray(offset, offset + 131071), offset);
  const model = decoder.finish();
  return { decoder, mesh: model.meshes[0] };
}
it('covers every complete tile across split records and retains only the original attributes', () => {
  const { bytes, width, height } = tiles();
  const { decoder, mesh } = decode(bytes);
  expect(decoder.previewSource).toBeUndefined();
  const surface = decoder.surface!;
  expect(mesh.positions.length).toBe(width * height * 18);
  expect([...surface.positions]).toEqual([0,0,0, width,0,0, 0,height,0, width,0,0, width,height,0, 0,height,0]);
  expect([...surface.normals]).toEqual(Array.from({ length: 18 }, (_, i) => Number(i % 3 === 2)));
  expect(surface.error).toBe(0);
});
it.each(['winding', 'gap', 'normal', 'off plane'] as const)('abandons every tile on a late %s mismatch without losing the preview records', mode => {
  const { bytes, view } = tiles(), last = bytes.length - 50;
  if (mode === 'normal') view.setFloat32(last + 8, -1, true);
  if (mode === 'off plane') view.setFloat32(last + 32, .01, true);
  if (mode === 'gap') view.setFloat32(last + 12, .5, true);
  if (mode === 'winding') {
    const first = bytes.slice(last + 12, last + 24);
    bytes.copyWithin(last + 12, last + 24, last + 36); bytes.set(first, last + 24);
  }
  const { decoder } = decode(bytes);
  expect(decoder.surface).toBeUndefined();
  expect(Buffer.compare(decoder.previewSource!, bytes)).toBe(0);
});
it('rejects invalid values even after many complete rows', () => {
  const { bytes, view } = tiles(); view.setFloat32(bytes.length - 10, NaN, true);
  expect(() => decode(bytes)).toThrow('invalid');
});
