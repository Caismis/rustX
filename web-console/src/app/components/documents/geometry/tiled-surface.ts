import { GEOMETRY_LIMITS as L } from './limits';
import type { GeometryPreviewData } from './model';

// A pair must cover one rectangle with the same winding and constant normal.
// Joining two rectangles requires an entire common edge and forward progress.
export class TiledSurface {
  private readonly corners = new Uint32Array(L.lodTriangles * 2 + 4);
  private used = 0;
  private next = 0;
  private readonly bits: Uint32Array;
  constructor(private readonly positions: Float32Array, private readonly normals: Float32Array) {
    this.bits = new Uint32Array(normals.buffer, normals.byteOffset, normals.length);
  }

  private same(a: number, b: number) {
    const p = this.positions;
    return p[a] === p[b] && p[a + 1] === p[b + 1] && p[a + 2] === p[b + 2];
  }
  private sameNormal(a: number, b: number) {
    const n = this.bits;
    return n[a] === n[b] && n[a + 1] === n[b + 1] && n[a + 2] === n[b + 2];
  }
  private axis(a: number, b: number) {
    const p = this.positions;
    const x = p[a] !== p[b], y = p[a + 1] !== p[b + 1], z = p[a + 2] !== p[b + 2];
    return Number(x) + Number(y) + Number(z) === 1 ? x ? 0 : y ? 1 : 2 : -1;
  }
  private merge() {
    const ids = this.corners, i = this.used - 8;
    const a = ids[i], d = ids[i + 3], next = ids[i + 4];
    if (!this.sameNormal(a, next)) return false;
    const p = this.positions;
    for (const edge of [1, 2]) {
      const axis = this.axis(a, ids[i + edge]);
      if (!this.same(ids[i + edge], next) || !this.same(d, ids[i + 7 - edge])) continue;
      const end = ids[i + 4 + edge];
      if ((p[end + axis] - p[next + axis]) * (p[next + axis] - p[a + axis]) <= 0) continue;
      ids[i + edge] = end; ids[i + 3] = ids[i + 7]; this.used -= 4;
      return true;
    }
    return false;
  }
  append(triangles: number) {
    const ids = this.corners;
    for (; this.next + 18 <= triangles * 9; this.next += 18) {
      const a = this.next, b = a + 3, c = a + 6;
      const x = this.axis(a, b), y = this.axis(a, c);
      if (x < 0 || y < 0 || x === y || !this.sameNormal(a, a + 9)) return false;
      let d: number;
      if (this.same(b, a + 9) && this.same(c, a + 15)) d = a + 12;
      else if (this.same(b, a + 12) && this.same(c, a + 9)) d = a + 15;
      else if (this.same(b, a + 15) && this.same(c, a + 12)) d = a + 9;
      else return false;
      if (this.axis(b, d) !== y || this.axis(c, d) !== x) return false;
      ids[this.used++] = a; ids[this.used++] = b; ids[this.used++] = c; ids[this.used++] = d;
      while (this.used >= 8 && this.merge()) { }
      if (this.used > L.lodTriangles * 2) return false;
    }
    return true;
  }
  finish(): GeometryPreviewData | undefined {
    if (!this.used || this.next !== this.positions.length || this.used * 3 >= this.next) return;
    const sourceVertices = new Uint32Array(this.used / 4 * 6);
    const positions = new Float32Array(sourceVertices.length * 3), normals = new Float32Array(positions.length);
    let vertex = 0;
    for (let i = 0; i < this.used; i += 4) for (const corner of [0, 1, 2, 1, 3, 2]) {
      const at = this.corners[i + corner];
      sourceVertices[vertex] = at / 3;
      positions.set(this.positions.subarray(at, at + 3), vertex * 3);
      normals.set(this.normals.subarray(at, at + 3), vertex * 3);
      vertex++;
    }
    return { positions, normals, sourceVertices, normalVertices: sourceVertices.slice(), error: 0 };
  }
}
