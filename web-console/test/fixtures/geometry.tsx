/** Actual delivery/workspace presentation and source owners; deterministic source bytes. */
import { Profiler, useState, useSyncExternalStore } from 'react';
import { createRoot } from 'react-dom/client';
import { DeliveryCards } from '../../src/app/components/Artifact';
import { PreviewContext } from '../../src/app/components/ArtifactPreview';
import { PreviewWorkspace } from '../../src/app/components/PreviewWorkspace';
import { PreviewWorkspaceOwner } from '../../src/app/preview-workspace';
import { WorkspaceFile, fileTabView, type WorkbenchCall } from '../../src/app/components/WorkbenchFiles';
import { previewDemands } from '../../src/client/session-files';
import type { FilePreviewOperation } from '../../shared/file-preview';
import { WorkspaceAuthority } from '../../src/workspaces/authority';
import { WorkspaceHostError, type ProductHostWorkspaces } from '../../shared/workspaces/host';
import { localeController } from '../../src/locale/controller';
import { applyTheme } from '../../src/app/appearance';
import { geometryFormat } from '../../src/app/components/documents/geometry/format';
import { Server } from '../fixture';
import type { SessionFileReference } from '../../../protocol/app-server/v109';
import '../../src/components/ui/coss.css';
import '../../src/presentation/theme/base.css';
import '../../src/presentation/theme/reset.css';

const names = ['cube.glb', 'cube.stl', 'cube-ascii.stl', 'cube.step', 'cube-inch.step', 'cube.iges', 'cube.brep', 'cube-textured.glb'];
const files = new Map<string, { data: Uint8Array<ArrayBuffer>; version: number }>();
const hints = new Set<() => void>(), reads: { name: string; version: number; probe: boolean }[] = [];
let available = true, hostId = 'geometry-host';
function file(name: string): SessionFileReference { return { scope: { conversation_id: 'original', device: '1', inode: String(names.indexOf(name) + 1) }, path: name, name, mime_type: 'application/octet-stream' }; }
async function source(name: string, range?: { offset: number; length: number }, signal?: AbortSignal) {
  signal?.throwIfAborted();
  if (!available) throw new WorkspaceHostError('revoked', 'authorization_revoked');
  if (!files.has(name)) { const response = await fetch(`/test/fixtures/geometry/${name}`, { signal }); if (!response.ok) throw new Error('Fixture missing'); files.set(name, { data: new Uint8Array(await response.arrayBuffer()), version: 1 }); }
  signal?.throwIfAborted();
  const value = files.get(name)!; reads.push({ name, version: value.version, probe: range?.length === 1 });
  const offset = range?.offset ?? 0, data = value.data.slice(offset, range ? offset + range.length : undefined);
  return { data, version: String(value.version), bytes: value.data.length, offset, eof: offset + data.length >= value.data.length };
}
const operations: { identity: string; name: string; kind: 'open' | 'read' | 'close'; version: string; offset?: number }[] = [];
async function openSource(name: string, signal: AbortSignal): Promise<FilePreviewOperation> {
  const metadata = await source(name, { offset: 0, length: 1 }, signal), bound = files.get(name)!, authority = hostId, identity = crypto.randomUUID();
  let closing: Promise<void> | undefined;
  const pending = new Set<Promise<Awaited<ReturnType<typeof source>>>>();
  const check = () => {
    signal.throwIfAborted();
    if (!available || authority !== hostId) throw new WorkspaceHostError('revoked', 'authorization_revoked');
    if (files.get(name) !== bound || String(bound.version) !== metadata.version || bound.data.length !== metadata.bytes) throw new WorkspaceHostError('changed', 'source_changed');
  };
  check(); operations.push({ identity, name, kind: 'open', version: metadata.version });
  return { version: metadata.version, bytes: metadata.bytes, file: file(name),
    read(range, active = signal) {
      if (closing || pending.size >= 2) return Promise.reject(new Error('Obsolete or full fixture operation'));
      const task = (async () => {
        active.throwIfAborted(); check(); const value = await source(name, range, AbortSignal.any([signal, active])); check(); active.throwIfAborted();
        operations.push({ identity, name, kind: 'read', version: value.version, offset: range.offset }); return value;
      })();
      pending.add(task); void task.finally(() => pending.delete(task)).catch(() => {}); return task;
    },
    close() { return closing ??= (async () => { await Promise.allSettled([...pending]); check(); await source(name, { offset: 0, length: 1 }, signal); check(); operations.push({ identity, name, kind: 'close', version: metadata.version }); })(); },
  };
}
function observe(changed: () => void) {
  hints.add(changed); let resolve!: () => void; const done = new Promise<void>(finish => { resolve = finish; });
  return { version: '1', done, close: async () => { hints.delete(changed); resolve(); } };
}
const server = new Server(); await server.attached('A', 'B');
const host: ProductHostWorkspaces = { ...server.workspaceHost,
  listWorkspaces: async () => ({ ...await server.workspaceHost.listWorkspaces(), authorityId: hostId }),
  openDeliveryPreview: async (_scope, read, signal) => {
    if (read.locator.type !== 'by_message_id') throw new Error('Wrong fixture source');
    return openSource(read.locator.message_id.replace('geometry:', ''), signal);
  },
  readDelivery: async (_scope, read) => {
    if (read.locator.type !== 'by_message_id') throw new Error('Wrong fixture source');
    const name = read.locator.message_id.replace('geometry:', '');
    if (read.read?.kind !== 'bytes') throw new Error('Geometry must use byte reads');
    return { file: file(name), ...await source(name, read.read.range) };
  },
  observeDelivery: async (_scope, _read, _file, changed) => observe(changed),
};
const authority = new WorkspaceAuthority(host); await authority.observe();
const owner = new PreviewWorkspaceOwner(server.client, host, authority); owner.start(); owner.selectSession('A');
const activity = { publications: 0, commits: 0 };
owner.subscribe(() => { activity.publications++; });
const workspaceViews = new Map(names.map(name => [name, fileTabView(undefined, () => available)]));
const call: WorkbenchCall = Object.assign(async (request: Parameters<WorkbenchCall>[0]) => {
  if (request.kind === 'preview') return { cwd: '/workspace', preview: await source(request.path, request.read.kind === 'bytes' ? request.read.range : undefined) };
  return {};
}, {
  openPreview: async (path: string, signal: AbortSignal) => {
    const demand = previewDemands(host, authority.capture()!.scope).privateReads;
    const operation = await demand.run(signal, () => openSource(path, signal));
    return { ...operation, read: (range: { offset: number; length: number }, active = signal) => demand.run(active, () => operation.read(range, active)), close: () => signal.aborted ? operation.close() : demand.run(signal, () => operation.close()) };
  },
  observe: async (_path: string, changed: () => void) => observe(changed),
});

function Fixture() {
  const snapshot = useSyncExternalStore(owner.subscribe, owner.getSnapshot);
  const [workbench, setWorkbench] = useState<string>(), [showWorkbench, setShowWorkbench] = useState(true);
  return <PreviewContext.Provider value={{ openPreview: artifact => { setWorkbench(undefined); owner.openPreview(artifact); }, download: artifact => { void owner.download(artifact); } }}>
    <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
      <button onClick={() => owner.collapse()}>Hide delivery</button><button onClick={() => owner.reveal()}>Show delivery</button>
      <button onClick={() => setShowWorkbench(value => !value)}>Toggle workspace body</button>
      <button onClick={() => { available = false; hostId = 'retired-host'; void authority.observe(); for (const view of workspaceViews.values()) view.preview?.dispose(); setWorkbench(undefined); }}>Revoke authority</button>
      <button onClick={() => localeController.setLocale('zh')}>Chinese</button>
      <button onClick={() => applyTheme('dark')}>Dark theme</button>
    </div>
    <div style={{ display: 'flex', gap: 4, flexWrap: 'wrap' }}>{names.map(name => <button key={name} onClick={() => { owner.showWorkbench(); setWorkbench(name); setShowWorkbench(true); }}>Workspace {name}</button>)}</div>
    <DeliveryCards conversationId="conversation-A" deliveries={names.map(name => ({ key: name, locator: { type: 'by_message_id', message_id: `geometry:${name}` }, index: 0, file: file(name) }))}/>
    <div style={{ height: 760, width: '100%' }}>
      <PreviewWorkspace owner={owner} snapshot={snapshot} focusRequest={0} returnFocus={() => {}}/>
      {workbench && showWorkbench && <WorkspaceFile key={workbench} path={workbench} call={call} view={workspaceViews.get(workbench)!} onOpen={() => {}}/>}
    </div>
  </PreviewContext.Provider>;
}
let raycastTimes: number[] = [];
Object.assign(window, { geometryContract: {
  async observeRaycasts() {
    const { Raycaster } = await import('three');
    const original = Raycaster.prototype.intersectObjects;
    raycastTimes = [];
    Raycaster.prototype.intersectObjects = new Proxy(original, {
      apply(target, receiver, args) {
        const start = performance.now();
        try { return Reflect.apply(target, receiver, args); }
        finally { raycastTimes.push(performance.now() - start); }
      },
    });
  },
  raycastTimes: () => [...raycastTimes],
  reads, operations, activity, source: (name: string) => [...files.get(name)!.data],
  async loadLargeStep() {
    const response = await fetch('/test/fixtures/large-step.step');
    if (!response.ok) throw new Error(`Large STEP fixture response: ${response.status}`);
    const data = new Uint8Array(await response.arrayBuffer());
    files.set('cube.step', { data, version: 1 }); return { bytes: data.byteLength };
  },
  async measureImport(name: string) {
    const bytes = files.get(name)!.data, format = geometryFormat(name), signal = new AbortController().signal;
    if (format === 'glb') {
      const { importGlb } = await import('../../src/app/components/documents/geometry/glb');
      const start = performance.now(), result = await importGlb(bytes, signal), elapsed = performance.now() - start;
      result.dispose(); return elapsed;
    }
    const { parseGeometry } = await import('../../src/app/components/documents/geometry/parse');
    const start = performance.now(), loaded = await parseGeometry(bytes, format, signal), elapsed = performance.now() - start; loaded.dispose(); return elapsed;
  },
  replace(name: string, data: number[]) { files.set(name, { data: new Uint8Array(data), version: (files.get(name)?.version ?? 0) + 1 }); hints.forEach(changed => changed()); },
  grid(side: number) {
    if (!Number.isSafeInteger(side) || side < 1 || side > 350) throw new Error('Invalid benchmark size');
    const data = new Uint8Array(84 + side * side * 2 * 50), view = new DataView(data.buffer); view.setUint32(80, side * side * 2, true);
    let at = 84;
    for (let y = 0; y < side; y++) for (let x = 0; x < side; x++) for (const points of [[x,y,0, x+1,y,0, x,y+1,0], [x+1,y,0, x+1,y+1,0, x,y+1,0]]) {
      view.setFloat32(at + 8, 1, true); points.forEach((value, index) => view.setFloat32(at + 12 + index * 4, value, true)); at += 50;
    }
    files.set('cube.stl', { data, version: 1 });
  },
  denseBox(side: number) {
    if (!Number.isSafeInteger(side) || side < 1 || side > 591) throw new Error('Invalid benchmark size');
    const triangles = 12 * side * side, data = new Uint8Array(84 + triangles * 50), view = new DataView(data.buffer);
    view.setUint32(80, triangles, true); let at = 84;
    for (let face = 0; face < 6; face++) {
      const axis = Math.floor(face / 2), u = (axis + 1) % 3, v = (axis + 2) % 3, sign = face % 2 ? 1 : -1;
      for (let y = 0; y < side; y++) for (let x = 0; x < side; x++) for (let triangle = 0; triangle < 2; triangle++, at += 50) {
        view.setFloat32(at + axis * 4, sign, true);
        for (let point = 0; point < 3; point++) {
          const corner = sign > 0 || point === 0 ? point : 3 - point, base = at + 12 + point * 12;
          view.setFloat32(base + axis * 4, sign / 2, true);
          view.setFloat32(base + u * 4, (x + Number(triangle ? corner < 2 : corner === 1)) / side - .5, true);
          view.setFloat32(base + v * 4, (y + Number(triangle ? corner > 0 : corner === 2)) / side - .5, true);
        }
      }
    }
    files.set('cube.stl', { data, version: 1 }); return { bytes: data.length, triangles, vertices: triangles * 3 };
  },
  mutate() {
    const value = files.get('cube.stl')!; const next = value.data.slice(), data = new DataView(next.buffer);
    for (let triangle = 0; triangle < data.getUint32(80, true); triangle++) for (let coordinate = 0; coordinate < 9; coordinate++) {
      const at = 84 + triangle * 50 + 12 + coordinate * 4; data.setFloat32(at, data.getFloat32(at, true) * 2, true);
    }
    files.set('cube.stl', { data: next, version: value.version + 1 }); hints.forEach(changed => changed());
  },
  snapshot: () => owner.getSnapshot().workspace?.tabs.map(tab => ({ name: tab.artifact.name, state: tab.view.geometry })),
} });
createRoot(document.getElementById('root')!).render(<Profiler id="geometry-fixture" onRender={() => { activity.commits++; }}><Fixture/></Profiler>);
