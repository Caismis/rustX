import { Color, SRGBColorSpace } from 'three';
import { GEOMETRY_LIMITS as L, requireGeometry as check } from './limits';
import { validateModel, validateModelStructure, type GeometryModel, type GeometryMesh } from './model';
import { TiledSurface } from './tiled-surface';

/** Sequential decoder: at most 83 header bytes / 49 record bytes survive a
 * binary chunk. ASCII retains a bounded token/name and decoded attribute pages. */
export class StlStreamDecoder {
  private offset = 0;
  private prefix = new Uint8Array(0);
  private binary?: BinaryStl;
  private ascii?: AsciiStl;
  private tiles?: TiledSurface;
  get surface() { return this.tiles?.finish(); }
  previewSource?: Uint8Array<ArrayBuffer>;
  constructor(private readonly bytes: number) { check(Number.isSafeInteger(bytes) && bytes >= 0 && bytes <= L.sourceBytes, 'limit'); }
  chunk(data: Uint8Array<ArrayBuffer>, offset: number) {
    check(offset === this.offset && data.length <= 2 * 1024 * 1024 && offset + data.length <= this.bytes);
    this.offset += data.length;
    if (!this.binary && !this.ascii) {
      const take = Math.min(84 - this.prefix.length, data.length), header = new Uint8Array(this.prefix.length + take);
      header.set(this.prefix); header.set(data.subarray(0, take), this.prefix.length); this.prefix = header;
      data = data.subarray(take);
      if (header.length < 84 && this.offset < this.bytes) return;
      const count = header.length >= 84 ? new DataView(header.buffer).getUint32(80, true) : 0;
      if (header.length >= 84 && 84 + count * 50 === this.bytes) {
        this.binary = new BinaryStl(header, count);
        if (!this.binary.hasColors && count * 3 > L.preparationVertices) {
          if (count % 2 === 0) this.tiles = new TiledSurface(this.binary.positions, this.binary.normals);
          else { this.previewSource = new Uint8Array(this.bytes); this.previewSource.set(header); }
        }
      }
      else { this.ascii = new AsciiStl(); this.ascii.chunk(header); }
      this.prefix = new Uint8Array(0);
    }
    if (!this.binary) { this.ascii!.chunk(data); return; }
    this.binary.chunk(data);
    if (this.tiles && !this.tiles.append(this.binary.face)) {
      this.tiles = undefined;
      this.previewSource = this.binary.previewRecords(this.bytes);
    } else if (this.previewSource) this.previewSource.set(data, this.offset - data.length);
  }
  finish(): GeometryModel {
    check(this.offset === this.bytes);
    const model = this.binary ? this.binary.finish() : this.ascii?.finish(); check(model, 'empty');
    if (this.binary) validateModelStructure(model); else validateModel(model);
    return model;
  }
}

class BinaryStl {
  readonly positions: Float32Array;
  readonly normals: Float32Array;
  private colors?: Float32Array;
  private tail = new Uint8Array(0);
  face = 0;
  private defaultColor = [0, 0, 0];
  private color = new Color();
  get hasColors() { return this.colors !== undefined; }
  constructor(header: Uint8Array, private readonly count: number) {
    check(count > 0, 'empty'); check(count <= L.triangles && count * 3 <= L.vertices, 'limit');
    const view = new DataView(header.buffer, header.byteOffset, header.byteLength);
    let colored = false;
    for (let index = 0; index <= 70; index++) {
      if (view.getUint32(index, false) === 0x434f4c4f && header[index + 4] === 82 && header[index + 5] === 61) {
        colored = true; this.color.setRGB(header[index + 6] / 255, header[index + 7] / 255, header[index + 8] / 255, SRGBColorSpace);
        this.defaultColor = [this.color.r, this.color.g, this.color.b];
      }
    }
    check(count * 9 * 4 * (colored ? 3 : 2) <= L.decodedBytes, 'limit');
    this.positions = new Float32Array(count * 9); this.normals = new Float32Array(count * 9);
    if (colored) this.colors = new Float32Array(count * 9);
  }
  private record(view: DataView, start: number) {
    check(this.face < this.count);
    const base = this.face++ * 9;
    let color = this.defaultColor;
    if (this.colors) {
      const packed = view.getUint16(start + 48, true);
      if (!(packed & 0x8000)) {
        this.color.setRGB((packed & 31) / 31, ((packed >> 5) & 31) / 31, ((packed >> 10) & 31) / 31, SRGBColorSpace);
        color = [this.color.r, this.color.g, this.color.b];
      }
    }
    const nx = view.getFloat32(start, true), ny = view.getFloat32(start + 4, true), nz = view.getFloat32(start + 8, true);
    check(Number.isFinite(nx) && Number.isFinite(ny) && Number.isFinite(nz));
    for (let i = 0; i < 9; i += 3) {
      const at = start + 12 + i * 4;
      const x = view.getFloat32(at, true), y = view.getFloat32(at + 4, true), z = view.getFloat32(at + 8, true);
      check(Math.abs(x) <= L.coordinate && Math.abs(y) <= L.coordinate && Math.abs(z) <= L.coordinate);
      this.positions[base + i] = x; this.positions[base + i + 1] = y; this.positions[base + i + 2] = z;
      this.normals[base + i] = nx; this.normals[base + i + 1] = ny; this.normals[base + i + 2] = nz;
      if (this.colors) this.colors.set(color, base + i);
    }
  }
  previewRecords(bytes: number) {
    const result = new Uint8Array(bytes), view = new DataView(result.buffer);
    view.setUint32(80, this.count, true);
    for (let face = 0; face < this.face; face++) {
      const offset = 84 + face * 50;
      for (let i = 0; i < 3; i++) view.setFloat32(offset + i * 4, this.normals[face * 9 + i], true);
      for (let i = 0; i < 9; i++) view.setFloat32(offset + 12 + i * 4, this.positions[face * 9 + i], true);
    }
    result.set(this.tail, 84 + this.face * 50);
    return result;
  }
  chunk(data: Uint8Array) {
    if (this.tail.length) {
      const take = Math.min(50 - this.tail.length, data.length), record = new Uint8Array(this.tail.length + take);
      record.set(this.tail); record.set(data.subarray(0, take), this.tail.length); data = data.subarray(take);
      if (record.length < 50) { this.tail = record; return; }
      this.record(new DataView(record.buffer), 0); this.tail = new Uint8Array(0);
    }
    const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
    let offset = 0;
    for (; offset + 50 <= data.length; offset += 50) this.record(view, offset);
    this.tail = data.slice(offset);
  }
  finish(): GeometryModel {
    check(!this.tail.length && this.face === this.count);
    return { meshes: [{ name: '', positions: this.positions, normals: this.normals, colors: this.colors, groups: [] }], root: { name: '', meshes: [0], children: [] } };
  }
}

type Page = { positions: Float32Array; normals: Float32Array; used: number };
type Solid = { name: string; pages: Page[]; triangles: number };
const PAGE_TRIANGLES = 8192;
class AsciiStl {
  private decoder = new TextDecoder('utf-8', { fatal: true });
  private token = '';
  private state: 'solid' | 'facet' | 'normal' | 'normal-values' | 'outer' | 'loop' | 'vertex' | 'vertex-values' | 'endloop' | 'endfacet' = 'solid';
  private nameMode?: 'solid' | 'endsolid';
  private name = '';
  private nameStarted = false;
  private nameLength = 0;
  private nameEnd = 0;
  private solids: Solid[] = [];
  private solid?: Solid;
  private numbers: number[] = [];
  private normal: number[] = [];
  private positions: number[] = [];
  private triangles = 0;
  chunk(data: Uint8Array) { this.text(this.decoder.decode(data, { stream: true })); }
  private text(text: string) {
    for (const character of text) {
      check(character !== '\0');
      if (this.nameMode) {
        if (character === '\r' || character === '\n') this.endName();
        else if (this.nameStarted || !/\s/.test(character)) { this.nameStarted = true; this.nameLength += character.length; if (!/\s/.test(character)) this.nameEnd = this.nameLength; if (this.name.length < 256) this.name += character; }
      } else if (/\s/.test(character)) {
        if (this.token) { const token = this.token; this.token = ''; this.accept(token); if (this.nameMode && (character === '\r' || character === '\n')) this.endName(); }
      } else { check(this.token.length < 128); this.token += character; }
    }
  }
  private endName() {
    if (this.nameMode === 'solid') {
      check(this.solids.length < L.parts, 'limit');
      this.solid = { name: this.name.slice(0, Math.min(256, this.nameEnd)), pages: [], triangles: 0 }; this.solids.push(this.solid); this.state = 'facet';
    } else { check(this.solid && this.solid.triangles > 0, 'empty'); this.solid = undefined; this.state = 'solid'; }
    this.nameMode = undefined; this.name = ''; this.nameStarted = false; this.nameLength = this.nameEnd = 0;
  }
  private accept(token: string) {
    const word = token.toLowerCase();
    switch (this.state) {
      case 'solid': check(word === 'solid'); this.nameMode = 'solid'; break;
      case 'facet':
        if (word === 'endsolid') { this.nameMode = 'endsolid'; break; }
        check(word === 'facet'); this.state = 'normal'; break;
      case 'normal': check(word === 'normal'); this.state = 'normal-values'; this.numbers = []; break;
      case 'normal-values': case 'vertex-values': {
        check(/^[+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?$/i.test(token));
        const value = Number(token); check(Number.isFinite(value) && (this.state === 'normal-values' || Math.abs(value) <= L.coordinate)); this.numbers.push(value);
        if (this.numbers.length === 3) {
          if (this.state === 'normal-values') { this.normal = this.numbers; this.positions = []; this.state = 'outer'; }
          else { this.positions.push(...this.numbers); this.state = this.positions.length === 9 ? 'endloop' : 'vertex'; }
        }
        break;
      }
      case 'outer': check(word === 'outer'); this.state = 'loop'; break;
      case 'loop': check(word === 'loop'); this.state = 'vertex'; break;
      case 'vertex': check(word === 'vertex'); this.state = 'vertex-values'; this.numbers = []; break;
      case 'endloop': check(word === 'endloop'); this.state = 'endfacet'; break;
      case 'endfacet': {
        check(word === 'endfacet'); check(++this.triangles <= L.triangles && this.triangles * 3 <= L.vertices && this.triangles * 72 <= L.decodedBytes, 'limit');
        const solid = this.solid!; let page = solid.pages.at(-1);
        if (!page || page.used === page.positions.length) { const capacity = Math.min(PAGE_TRIANGLES, 32 * 2 ** Math.min(8, solid.pages.length)); page = { positions: new Float32Array(capacity * 9), normals: new Float32Array(capacity * 9), used: 0 }; solid.pages.push(page); }
        page.positions.set(this.positions, page.used);
        for (let vertex = 0; vertex < 3; vertex++) page.normals.set(this.normal, page.used + vertex * 3);
        page.used += 9; solid.triangles++; this.state = 'facet'; break;
      }
    }
  }
  finish(): GeometryModel {
    this.text(this.decoder.decode());
    if (this.token) { this.accept(this.token); this.token = ''; }
    if (this.nameMode) this.endName();
    check(this.state === 'solid' && !this.solid); check(this.triangles > 0, 'empty');
    const meshes: GeometryMesh[] = this.solids.map(solid => {
      const positions = new Float32Array(solid.triangles * 9), normals = new Float32Array(solid.triangles * 9); let offset = 0;
      while (solid.pages.length) { const page = solid.pages.shift()!; positions.set(page.positions.subarray(0, page.used), offset); normals.set(page.normals.subarray(0, page.used), offset); offset += page.used; }
      solid.pages = []; return { name: solid.name, positions, normals, groups: [] };
    });
    return { meshes, root: { name: '', meshes: meshes.map((_, index) => index), children: [] } };
  }
}
