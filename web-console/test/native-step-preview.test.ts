// @vitest-environment node
import { once } from 'node:events';
import { createServer } from 'node:http';
import { mkdtemp, readFile, rename, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { describe, expect, it, vi } from 'vitest';
import { Box3, BoxGeometry, BufferGeometry, Float32BufferAttribute, Group, Mesh, MeshStandardMaterial, Triangle, Vector3, type Object3D } from 'three';
import { workspaceHandler } from '../host/http';
import { NativeStepPreview } from '../host/step-preview';
import { FixtureWorkspaceHost as LocalWorkspaceHost } from './fixture-workspace-host.ts';
import { readGeometrySource } from '../src/client/geometry-source';
import { importGlb } from '../src/app/components/documents/geometry/glb';
import { disposeScene, modelScene } from '../src/app/components/documents/geometry/scene-resources';
import { createStructure } from '../src/app/components/documents/geometry/structure';
import { HttpWorkspaceHost } from '../src/workspaces/http-host';
import type { WorkbenchCall } from '../shared/workspaces/workbench';
import { stepRootCases } from './geometry-step-fixtures';

const cleanup = vi.hoisted(() => ({ barrier: undefined as undefined | ((path: string) => Promise<void>) }));
vi.mock('node:fs/promises', async importOriginal => {
  const fs = await importOriginal<typeof import('node:fs/promises')>();
  return {
    ...fs,
    rm: async (...args: Parameters<typeof fs.rm>) => {
      const [path] = args;
      if (typeof path === 'string' && path.split('/').at(-1)?.startsWith('rustx-step-preview-')) await cleanup.barrier?.(path);
      return fs.rm(...args);
    },
  };
});

function latch() {
  let release!: () => void;
  const reached = new Promise<void>(resolve => { release = resolve; });
  return { reached, release };
}

const signal = () => new AbortController().signal;
const glb = await readFile(new URL('./fixtures/geometry/cube.glb', import.meta.url));
const nativeExecutable = process.env.RUSTX_NATIVE_STEP_EXECUTABLE;
if (process.env.RUSTX_REQUIRE_NATIVE_STEP === '1' && (process.platform !== 'linux' || !nativeExecutable))
  throw new Error('The required real OCCT STEP helper is unavailable');

async function fixture() {
  const root = await mkdtemp(join(tmpdir(), 'rustx-native-step-test-'));
  const executable = join(root, 'fake-converter'), ready = join(root, 'ready');
  await writeFile(executable, `#!${process.execPath}
const fs = require('node:fs');
const input = fs.readFileSync(3, 'utf8');
if (input === 'external') process.exit(3);
if (input === 'malformed') process.exit(2);
const publish = () => {
  fs.writeFileSync('preview.glb', Buffer.from(${JSON.stringify(glb.toString('base64'))}, 'base64'));
  fs.writeFileSync('timing.json', JSON.stringify({ occt: '7.6.1', threads: +process.argv[2], readMs: 1, parseMs: 2, transferMs: 3, meshMs: 4, encodeMs: 5, roots: 1, peakRssKiB: 50 }));
};
if (input.startsWith('wait')) {
  fs.writeFileSync(${JSON.stringify(ready)}, String(process.pid));
  setTimeout(publish, input === 'wait' ? 400 : 60_000);
} else publish();
`, { mode: 0o700 });
  const config = { executable, threads: 1 } as const;
  const source = join(root, 'model.stp');
  await writeFile(source, 'model');
  return { root, source, config, pid: () => vi.waitFor(async () => Number(await readFile(ready, 'utf8'))), close: () => rm(root, { recursive: true, force: true }) };
}

describe.runIf(process.platform === 'linux')('Workbench native STEP carrier', () => {
  it('delivers an admitted GLB for STEP/STP with the original file version', async () => {
    const f = await fixture();
    const host = new LocalWorkspaceHost({ nativeFilesystem: 'shared', stepPreviewConverter: f.config, endpoint: 'ws://127.0.0.1:8080', registrations: [{ id: 'root', cwd: f.root, displayName: 'Root' }], metadataFile: join(f.root, 'registry.json') });
    const server = createServer(workspaceHandler(host));
    server.listen(0, '127.0.0.1'); await once(server, 'listening');
    try {
      const address = server.address();
      if (!address || typeof address === 'string') throw new Error('Missing Host address');
      const origin = `http://127.0.0.1:${address.port}`;
      vi.stubGlobal('location', new URL(origin));
      const adapter = new HttpWorkspaceHost(`${origin}/product-host`);
      const scope = await adapter.listWorkspaces(), target = { workspace_id: scope.workspaces[0].id };
      const call: WorkbenchCall = { target, request: { kind: 'preview', path: 'model.stp', read: { kind: 'bytes', range: { offset: 0, length: 1 } } } };
      const source = await adapter.workbench(scope, call, signal());
      const result = await readGeometrySource(active => adapter.openWorkspacePreview(scope, call, active), signal());
      expect(result.version).toBe(source.preview?.version);
      expect(result.nativeStep).toMatchObject({ threads: 1, roots: 1, transferMs: 3 });
      expect(Buffer.from(result.data)).toEqual(glb);
      const loaded = await importGlb(result.data, signal()); expect(loaded.bounds.isEmpty()).toBe(false); loaded.dispose();
      await writeFile(f.source, 'malformed');
      await expect(adapter.openWorkspacePreview(scope, call, signal())).rejects.toThrow('parser_failure');
      await writeFile(f.source, 'external');
      await expect(adapter.openWorkspacePreview(scope, call, signal())).rejects.toThrow('native_step_external');
    } finally {
      vi.unstubAllGlobals();
      await host.close();
      await new Promise<void>(resolve => server.close(() => resolve()));
      await f.close();
    }
  });

  it('rejects mutation and retired authority during conversion and final settlement', async () => {
    const f = await fixture(), converter = new NativeStepPreview(f.config);
    try {
      await writeFile(f.source, 'wait');
      const opening = converter.open(f.root, 'model.stp', async () => {}, signal());
      const changed = expect(opening).rejects.toMatchObject({ kind: 'source_changed' });
      await f.pid(); await writeFile(f.source, 'replacement'); await changed;
      const retired = new Error('authorization_retired');
      let live = true;
      const reauthorize = async () => { if (!live) throw retired; };
      const operation = await converter.open(f.root, 'model.stp', reauthorize, signal());
      live = false;
      await expect(operation.read({ offset: 0, length: 20 })).rejects.toBe(retired);
      await expect(operation.close()).rejects.toBe(retired);
      live = true;
      const next = await converter.open(f.root, 'model.stp', reauthorize, signal());
      await writeFile(f.source, 'new revision');
      await expect(next.close()).rejects.toMatchObject({ kind: 'source_changed' });
    } finally { await f.close(); }
  });

  it.each(['source', 'authority'] as const)('rejects %s changes while the native preview asset retires', async change => {
    const f = await fixture(), converter = new NativeStepPreview(f.config);
    const entered = latch(), continueCleanup = latch();
    const revoked = new Error('authorization_retired');
    let authorized = true;
    try {
      const operation = await converter.open(f.root, 'model.stp', async () => { if (!authorized) throw revoked; }, signal());
      cleanup.barrier = async () => { entered.release(); await continueCleanup.reached; };
      const closing = operation.close();
      await entered.reached;
      if (change === 'source') {
        const replacement = join(f.root, 'replacement.stp');
        await writeFile(replacement, 'another STEP version');
        await rename(replacement, f.source);
      } else authorized = false;
      continueCleanup.release();
      if (change === 'source') await expect(closing).rejects.toMatchObject({ kind: 'source_changed' });
      else await expect(closing).rejects.toBe(revoked);
    } finally {
      continueCleanup.release();
      cleanup.barrier = undefined;
      await f.close();
    }
  });

  it('preserves settlement uncertainty if asset cleanup fails during cancellation', async () => {
    const f = await fixture(), abort = new AbortController();
    const entered = latch(), continueCleanup = latch();
    let assetDirectory: string | undefined;
    try {
      const operation = await new NativeStepPreview(f.config).open(f.root, 'model.stp', async () => {}, abort.signal);
      cleanup.barrier = async path => {
        assetDirectory = path;
        entered.release();
        await continueCleanup.reached;
        throw new Error('Asset cleanup failed');
      };
      const closing = operation.close();
      await entered.reached;
      abort.abort();
      continueCleanup.release();
      await expect(closing).rejects.toMatchObject({ kind: 'file_settlement_unknown' });
    } finally {
      continueCleanup.release();
      cleanup.barrier = undefined;
      if (assetDirectory) await rm(assetDirectory, { recursive: true, force: true });
      await f.close();
    }
  });

  it('settles a running converter when the owning Product Host retires', async () => {
    const f = await fixture();
    const host = new LocalWorkspaceHost({ nativeFilesystem: 'shared', stepPreviewConverter: f.config, endpoint: 'ws://127.0.0.1:8080', registrations: [{ id: 'root', cwd: f.root, displayName: 'Root' }], metadataFile: join(f.root, 'registry.json') });
    try {
      await writeFile(f.source, 'wait indefinitely');
      const scope = await host.listWorkspaces();
      const opening = host.openWorkspacePreview(scope, {
        target: { workspace_id: scope.workspaces[0].id },
        request: { kind: 'preview', path: 'model.stp', read: { kind: 'bytes' } },
      }, signal());
      const retired = expect(opening).rejects.toHaveProperty('name', 'AbortError');
      const pid = await f.pid();
      await host.close(); await retired;
      expect(() => process.kill(pid, 0)).toThrow(expect.objectContaining({ code: 'ESRCH' }));
    } finally { await host.close(); await f.close(); }
  });

  it.each(['abort', 'timeout'] as const)('waits for child settlement before releasing admission after %s', async kind => {
    const f = await fixture(), converter = new NativeStepPreview(f.config, kind === 'timeout' ? 600 : 10_000);
    const abort = new AbortController();
    try {
      await writeFile(f.source, 'wait indefinitely');
      const opening = converter.open(f.root, 'model.stp', async () => {}, abort.signal);
      const rejected = kind === 'abort' ? expect(opening).rejects.toHaveProperty('name', 'AbortError') : expect(opening).rejects.toThrow('parser_timeout');
      const pid = await f.pid();
      await expect(converter.open(f.root, 'model.stp', async () => {}, signal())).rejects.toMatchObject({ kind: 'capacity' });
      if (kind === 'abort') abort.abort();
      await rejected;
      expect(() => process.kill(pid, 0)).toThrow(expect.objectContaining({ code: 'ESRCH' }));
      await writeFile(f.source, 'model');
      await (await converter.open(f.root, 'model.stp', async () => {}, signal())).close();
    } finally { abort.abort(); await f.close(); }
  });
});

it.runIf(process.platform === 'linux' && !!nativeExecutable)('requires real OCCT transfer coverage for all declared STEP roots', async () => {
  const root = await mkdtemp(join(tmpdir(), 'rustx-step-roots-'));
  const cases = stepRootCases(await readFile(new URL('./fixtures/geometry/cube.step', import.meta.url), 'utf8'));
  const converter = new NativeStepPreview({ executable: nativeExecutable!, threads: 1 });
  async function write(name: string, next: string) {
    await writeFile(join(root, name), next);
    return name;
  }
  const source = (name: string) => readGeometrySource(active => converter.open(root, name, async () => {}, active), signal());
  try {
    const complete = await write('complete.step', cases.complete);
    expect((await source(complete)).nativeStep?.roots).toBe(2);
    const metadata = await write('metadata-only.step', cases.metadata);
    expect((await source(metadata)).nativeStep?.roots).toBe(1);
    const wire = await write('wire.step', cases.wire);
    expect((await source(wire)).nativeStep?.roots).toBe(1);
    const partial = await write('partial.step', cases.partial);
    await expect(source(partial)).rejects.toThrow('parser_failure');
    const emptyWire = await write('empty-wire.step', cases.emptyWire);
    await expect(source(emptyWire)).rejects.toThrow('parser_failure');
  } finally { await rm(root, { recursive: true, force: true }); }
});

// WASM bakes STEP placements into millimeter vertices. GLB can share local
// geometry and choose different diagonals on planar faces. Compare the
// world-space surfaces in both directions, so a moved surface fails even when
// the vertices, triangle count and area agree.
function worldTriangles(mesh: Mesh, scale: number) {
  const geometry = mesh.geometry, points = geometry.getAttribute('position');
  const vertices = Array.from({ length: points.count }, (_, i) => new Vector3().fromBufferAttribute(points, i)
    .applyMatrix4(mesh.matrixWorld).multiplyScalar(scale));
  const count = geometry.index?.count ?? points.count, vertex = (i: number) => vertices[geometry.index?.getX(i) ?? i];
  return Array.from({ length: count / 3 }, (_, i) => new Triangle(vertex(3 * i), vertex(3 * i + 1), vertex(3 * i + 2)));
}

// Every vertex, edge midpoint and centroid of `from` must lie within
// `tolerance` of some triangle of `to`. A uniform grid keeps this linear.
function assertSurfaceWithin(from: Triangle[], to: Triangle[], tolerance: number, label: string) {
  const box = new Box3(), extent = new Vector3();
  const size = Math.max(tolerance, to.reduce((sum, triangle) => sum + box.setFromPoints([triangle.a, triangle.b, triangle.c]).getSize(extent).length(), 0) / Math.max(1, to.length));
  const cell = (value: number) => Math.floor(value / size), key = (x: number, y: number, z: number) => `${x},${y},${z}`;
  const grid = new Map<string, Triangle[]>();
  for (const triangle of to) {
    box.setFromPoints([triangle.a, triangle.b, triangle.c]).expandByScalar(tolerance);
    for (let x = cell(box.min.x); x <= cell(box.max.x); x++) for (let y = cell(box.min.y); y <= cell(box.max.y); y++)
      for (let z = cell(box.min.z); z <= cell(box.max.z); z++) {
        const list = grid.get(key(x, y, z));
        if (list) list.push(triangle); else grid.set(key(x, y, z), [triangle]);
      }
  }
  const closest = new Vector3();
  for (const triangle of from) {
    const { a, b, c } = triangle;
    const samples = [a, b, c, a.clone().add(b).multiplyScalar(.5), b.clone().add(c).multiplyScalar(.5), c.clone().add(a).multiplyScalar(.5), triangle.getMidpoint(new Vector3())];
    for (const point of samples) {
      const near = grid.get(key(cell(point.x), cell(point.y), cell(point.z))) ?? [];
      if (!near.some(candidate => candidate.closestPointToPoint(point, closest).distanceToSquared(point) <= tolerance ** 2))
        throw new Error(`${label} surface point ${point.toArray()} m is farther than ${tolerance} m from the other surface`);
    }
  }
}

function compareGeometry(wasm: Mesh, native: Mesh, label: string) {
  const positions = wasm.geometry.getAttribute('position'), other = native.geometry.getAttribute('position');
  expect(other.count, `${label} vertices`).toBe(positions.count);
  expect(native.geometry.index?.count ?? other.count, `${label} triangle corners`).toBe(wasm.geometry.index?.count ?? positions.count);
  const expected = worldTriangles(wasm, .001), actual = worldTriangles(native, 1);
  const area = (triangles: Triangle[]) => triangles.reduce((sum, triangle) => sum + triangle.getArea(), 0);
  expect(Math.abs(area(expected) - area(actual)), `${label} surface area`).toBeLessThan(area(expected) * 1e-5);
  // One micrometer, matching the converters' shared vertex precision.
  assertSurfaceWithin(expected, actual, 1e-6, `${label} WASM`);
  assertSurfaceWithin(actual, expected, 1e-6, `${label} native`);
}

it('accepts an alternate diagonal on a planar quad and rejects one on a saddle', () => {
  const quad = (heights: number[], diagonal: 0 | 1) => {
    const corners = [[0, 0], [1, 0], [1, 1], [0, 1]].map(([x, y], i) => [x, y, heights[i]]);
    const order = diagonal ? [0, 1, 2, 0, 2, 3] : [0, 1, 3, 1, 2, 3];
    const geometry = new BufferGeometry().setAttribute('position', new Float32BufferAttribute(order.flatMap(i => corners[i]), 3));
    const mesh = new Mesh(geometry); mesh.updateMatrixWorld(true);
    return mesh;
  };
  const millimeters = (mesh: Mesh) => { mesh.scale.setScalar(1000); mesh.updateMatrixWorld(true); return mesh; };
  expect(() => compareGeometry(millimeters(quad([0, 0, 0, 0], 0)), quad([0, 0, 0, 0], 1), 'planar')).not.toThrow();
  expect(() => compareGeometry(millimeters(quad([1, 0, 1, 0], 0)), quad([1, 0, 1, 0], 1), 'saddle')).toThrow(/surface point/);
});

// STEP instance names live on occurrences. WASM names a mesh's product, while
// the native GLB names its occurrence, so the expected label at `level` comes
// from the instance whose world region contains the mesh (millimeters).
const instanceLabels: Record<string, { level: number; envelope: [number[], number[]]; instances: { label: string; offset: number[] }[] }> = {
  'instance-colors.step': { level: 1, envelope: [[0, 0, 0], [10, 10, 10]],
    instances: [{ label: 'Inherited red', offset: [0, 0, 0] }, { label: 'Override blue', offset: [30, 0, 0] }] },
  'bracket-array.step': { level: 1, envelope: [[-60, 0, -40], [60, 72, 40]],
    instances: Array.from({ length: 8 }, (_, index) => ({ label: `Bracket ${index + 1}`, offset: [150 * (index % 4), 0, 110 * Math.floor(index / 4)] })) },
};

type Occurrence = { mesh: Mesh; path: string[]; placement: string; bounds: Box3 };

function summarize(scene: Object3D, meters: number, primitives?: ReadonlySet<Object3D>) {
  const structure = createStructure(scene, new Vector3(), undefined, primitives);
  const names = new Map(structure.parts.map(part => [part.id, part.name]));
  const occurrences: Occurrence[] = [], colorAssignments: string[] = [];
  let triangles = 0;
  scene.updateMatrixWorld(true);
  scene.traverse(item => {
    if (!(item instanceof Mesh)) return;
    const path: string[] = [];
    for (let node: Object3D | null = item; node; node = node.parent) {
      const name = names.get(structure.occurrenceIds.get(node)!);
      // WASM may wrap a mesh in a single group of the same product name.
      if (name && !(node === item.parent && node.children.length === 1 && name === path[0])) path.unshift(name);
    }
    triangles += (item.geometry.index?.count ?? item.geometry.getAttribute('position').count) / 3;
    item.geometry.computeBoundingBox();
    const bounds = item.geometry.boundingBox!.clone().applyMatrix4(item.matrixWorld);
    bounds.min.multiplyScalar(meters * 1000); bounds.max.multiplyScalar(meters * 1000);
    const placement = [...bounds.min.toArray(), ...bounds.max.toArray()].map(value => Math.round(value * 1000)).join(',');
    occurrences.push({ mesh: item, path, placement, bounds });
    const colors = (Array.isArray(item.material) ? item.material : [item.material])
      .filter(material => material instanceof MeshStandardMaterial)
      .map(material => material.color.toArray().map(value => Math.round(value * 1000)).join(','));
    colorAssignments.push(`${placement}: ${colors.sort().join(' | ')}`);
  });
  return { occurrences, triangles, colorAssignments: colorAssignments.sort() };
}

function expectedPath(name: string, occurrence: Occurrence) {
  const labels = instanceLabels[name];
  if (!labels) return occurrence.path;
  const [low, high] = labels.envelope;
  const owner = labels.instances.filter(({ offset }) => new Box3(new Vector3(...low).add(new Vector3(...offset)), new Vector3(...high).add(new Vector3(...offset)))
    .expandByScalar(1e-3).containsBox(occurrence.bounds));
  if (owner.length !== 1) throw new Error(`${name} ${occurrence.path.join('/')} at ${occurrence.placement} lies in ${owner.length} instance regions`);
  return occurrence.path.map((part, level) => level === labels.level ? owner[0].label : part);
}

// Pair occurrences by world placement and expected path, independent of the
// exporter's traversal order. Each identity must be unique on both sides.
function pairOccurrences(fixture: string, expected: Occurrence[], actual: Occurrence[], name = fixture) {
  const identity = (path: string[], occurrence: Occurrence) => `${occurrence.placement} ${JSON.stringify(path)}`;
  const index = new Map<string, Occurrence>();
  for (const occurrence of actual) {
    const key = identity(occurrence.path, occurrence);
    if (index.has(key)) throw new Error(`${name} has two native occurrences ${key}`);
    index.set(key, occurrence);
  }
  expect(actual, `${name} mesh count`).toHaveLength(expected.length);
  return expected.map(occurrence => {
    const key = identity(expectedPath(fixture, occurrence), occurrence), match = index.get(key);
    if (!match) throw new Error(`${name} has no native occurrence ${key}`);
    index.delete(key);
    return [occurrence, match] as const;
  });
}

it('pairs permuted sibling occurrences by identity and rejects swapped names', () => {
  const scene = (order: string[], names: Record<string, string> = {}) => {
    const root = new Group(); root.name = 'Colored instances';
    for (const label of order) {
      const mesh = new Mesh(new BoxGeometry(10, 10, 10).translate(5, 5, 5), new MeshStandardMaterial());
      mesh.name = names[label] ?? label; mesh.position.x = label === 'Override blue' ? 30 : 0; root.add(mesh);
    }
    return summarize(root, .001).occurrences;
  };
  const expected = scene(['Inherited red', 'Override blue']);
  expect(pairOccurrences('permuted', expected, scene(['Override blue', 'Inherited red'])).map(([a, b]) => [a.path, b.path]))
    .toEqual([[['Colored instances', 'Inherited red'], ['Colored instances', 'Inherited red']], [['Colored instances', 'Override blue'], ['Colored instances', 'Override blue']]]);
  const swapped = scene(['Inherited red', 'Override blue'], { 'Inherited red': 'Override blue', 'Override blue': 'Inherited red' });
  expect(() => pairOccurrences('swapped', expected, swapped)).toThrow(/no native occurrence/);
  const products = scene(['Inherited red', 'Override blue'], { 'Inherited red': 'Cube', 'Override blue': 'Cube' });
  expect(pairOccurrences('instance-colors.step', products, scene(['Override blue', 'Inherited red'])).map(([, b]) => b.path[1]))
    .toEqual(['Inherited red', 'Override blue']);
});

it.runIf(process.platform === 'linux' && !!nativeExecutable)('preserves STEP occurrence hierarchy, full-detail geometry and assembly colors against pinned WASM', async () => {
  const { importCad } = await import('../src/app/components/documents/geometry/cad');
  const module = await WebAssembly.compile(await readFile(new URL('../node_modules/occt-import-js/dist/occt-import-js.wasm', import.meta.url)));
  const root = await mkdtemp(join(tmpdir(), 'rustx-step-parity-'));
  try {
    const assemblies = ['mounting-bracket.step', 'bracket-array.step', 'instance-colors.step', 'lod-assembly.step', 'curved-100.step'];
    const waveDirectory = process.env.RUSTX_STEP_WAVE_DIR;
    const waves = waveDirectory ? ['wave-4.step', 'large-step.step', 'wave-12.step'] : [];
    for (const name of ['cube.step', 'cube-inch.step', 'pole-sphere.step', ...assemblies, ...waves]) {
      const source = await readFile(waveDirectory && waves.includes(name)
        ? join(waveDirectory, name)
        : new URL(`./fixtures/geometry/${name}`, import.meta.url));
      await writeFile(join(root, name), source);
      const wasm = modelScene(await importCad(Uint8Array.from(source), 'step', module));
      try {
        const min = wasm.bounds.min.clone().multiplyScalar(.001), max = wasm.bounds.max.clone().multiplyScalar(.001);
        const tolerance = wasm.bounds.getSize(new Vector3()).length() * .001 * 1e-5;
        const expected = summarize(wasm.scene, .001);
        if (name === 'instance-colors.step') expect(expected.colorAssignments).toEqual([
          '0,0,0,10000,10000,10000: 1000,0,0',
          '30000,0,0,40000,10000,10000: 0,0,1000',
        ]);
        for (const threads of [1, 8] as const) {
          const converter = new NativeStepPreview({ executable: nativeExecutable!, threads });
          const result = await readGeometrySource(active => converter.open(root, name, async () => {}, active), signal());
          const native = await importGlb(result.data, signal(), true);
          try {
            expect(native.bounds.min.distanceTo(min), `${name} min, ${threads} threads`).toBeLessThan(tolerance);
            expect(native.bounds.max.distanceTo(max), `${name} max, ${threads} threads`).toBeLessThan(tolerance);
            const actual = summarize(native.scene, 1, native.materialPrimitives);
            const label = `${name}, ${threads} threads`;
            for (const [wasmOccurrence, nativeOccurrence] of pairOccurrences(name, expected.occurrences, actual.occurrences, label))
              compareGeometry(wasmOccurrence.mesh, nativeOccurrence.mesh, `${label} ${nativeOccurrence.path.join('/')}`);
            expect(actual.triangles, `${name} triangles, ${threads} threads`).toBe(expected.triangles);
            if (assemblies.includes(name))
              expect(actual.colorAssignments, `${name} colors by occurrence, ${threads} threads`).toEqual(expected.colorAssignments);
            if (name === 'bracket-array.step') expect(new Set(actual.occurrences.map(occurrence => occurrence.placement)).size).toBe(96);
          } finally { native.dispose(); }
        }
      } finally { disposeScene([wasm.scene]); }
    }
  } finally { await rm(root, { recursive: true, force: true }); }
}, process.env.RUSTX_STEP_WAVE_DIR ? 180_000 : 30_000);
