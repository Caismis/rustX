import { GEOMETRY_LIMITS as L, GeometryError, type GeometryFailure } from './limits';
import { type GeometryModel, type GeometryPreviewData } from './model';
import { modelScene, prepareModelScene, disposeScene } from './scene-resources';
import type { GeometryFormat } from './format';
import { geometryStageObserver, type GeometryImportStage } from './stages';
import { cadCode } from './cad-code';
import type { GeometrySource } from '../../../../../shared/geometry-source';
import { lodAdmission, type GeometryLodLevel } from './lod-data';

let active = 0;
export type PreparedGeometry = ReturnType<typeof modelScene> & { prepareStart: number; pendingPreview: boolean; ready: Promise<void>; startPreview(): void; dispose(): void };
export type GeometryLod = Pick<ReturnType<typeof modelScene>, 'scene' | 'bounds'> & { level: GeometryLodLevel; dispose(): void };
/** One disposable import Worker per body. Only the content owner can relinquish
 * a large copy that cannot fit its inactive cache; other input is copied. */
export function parseGeometry(bytes: Uint8Array<ArrayBuffer>, format: Exclude<GeometryFormat, 'glb'>, signal: AbortSignal, onStage?: (stage: GeometryImportStage) => void, takeBytes?: () => Uint8Array<ArrayBuffer> | undefined, onLod?: (lod: GeometryLod) => void): Promise<PreparedGeometry> {
  signal.throwIfAborted();
  if (bytes.length > L.sourceBytes) return Promise.reject(new GeometryError('limit'));
  if (active >= L.owners) return Promise.reject(new GeometryError('capacity'));
  active++;
  return admittedGeometry(bytes, format, signal, performance.now() + (format === 'stl' ? L.timeoutMs : L.cadTimeoutMs), onStage, takeBytes, onLod);
}

/** Starts the deadline before the source is opened, including read, decode and
 * final source validation. Only acknowledged pages enter the disposable Worker. */
export function parseGeometryStream(source: GeometrySource, signal: AbortSignal, onStage?: (stage: GeometryImportStage) => void, onLod?: (lod: GeometryLod) => void): Promise<PreparedGeometry> {
  signal.throwIfAborted();
  if (active >= L.owners) return Promise.reject(new GeometryError('capacity'));
  active++;
  return admittedGeometry(undefined, 'stl', signal, performance.now() + L.timeoutMs, onStage, undefined, onLod, source);
}

function admittedGeometry(input: Uint8Array<ArrayBuffer> | undefined, format: Exclude<GeometryFormat, 'glb'>, signal: AbortSignal | undefined, deadline: number, onStage?: (stage: GeometryImportStage) => void, takeBytes?: () => Uint8Array<ArrayBuffer> | undefined, onLod?: (lod: GeometryLod) => void, source?: GeometrySource): Promise<PreparedGeometry> {
  return new Promise((resolve, reject) => {
    let worker: Worker | undefined, dispatched = false, delivered = false, prepared: ReturnType<typeof modelScene> | undefined;
    let previewTimer: ReturnType<typeof setTimeout> | undefined, settleReady!: () => void;
    const ready = new Promise<void>(resolve => { settleReady = resolve; });
    const stage = geometryStageObserver(format, value => onStage?.(value));
    let finished = false;
    const streamController = new AbortController();
    let acknowledgement: { offset: number; resolve(): void; reject(error: unknown): void } | undefined;
    let sourceComplete = false;
    const lods = lodAdmission();
    const finish = () => {
      if (finished) return; finished = true;
      streamController.abort(); acknowledgement?.reject(new DOMException('Geometry preview closed', 'AbortError')); acknowledgement = undefined; source = undefined;
      clearTimeout(timer); clearTimeout(previewTimer); signal?.removeEventListener('abort', abort);
      prepared?.finishPreviews(); settleReady();
      input = undefined; signal = undefined; onStage = undefined; takeBytes = undefined; onLod = undefined;
      if (worker) { worker.onmessage = worker.onerror = worker.onmessageerror = null; worker.terminate(); worker = undefined; }
      active--;
    };
    const fail = (code: GeometryFailure) => { finish(); if (!delivered) reject(new GeometryError(code)); };
    const abort = () => { finish(); if (!delivered) reject(new DOMException('Geometry preview closed', 'AbortError')); };
    const timer = setTimeout(() => fail('timeout'), Math.max(0, deadline - performance.now()));
    signal!.addEventListener('abort', abort, { once: true });
    try { worker = format === 'stl'
      ? new Worker(new URL('./stl-worker.ts', import.meta.url), { type: 'module', name: 'rustx-stl' })
      : new Worker(new URL('./cad-worker.ts', import.meta.url), { type: 'module', name: 'rustx-cad' }); }
    catch { fail('worker'); return; }
    worker.onerror = worker.onmessageerror = () => fail('worker');
    let admitting = false, surface: GeometryPreviewData | undefined;
    worker.onmessage = async event => {
      if (finished || signal?.aborted || !dispatched) return;
      if (admitting) { fail('invalid'); return; }
      if (performance.now() > deadline) { fail('timeout'); return; }
      if (event.data?.kind === 'stream-ack') {
        if (!source || !acknowledgement || event.data.offset !== acknowledgement.offset) { fail('invalid'); return; }
        const pending = acknowledgement; acknowledgement = undefined; pending.resolve(); return;
      }
      if (event.data?.kind === 'preview') {
        if (!delivered || !prepared) { fail('invalid'); return; }
        try {
          const values = event.data.previews;
          if (!Array.isArray(values) || values.length > L.parts) throw new GeometryError('invalid');
          for (const value of values) prepared.setPreview(value.mesh, value.data);
        } catch {  }
        finish(); return;
      }
      if (delivered) return;
      if (event.data?.kind === 'lod' || event.data?.kind === 'surface') {
        try {
          let { level, model } = event.data;
          if (event.data.kind === 'surface') {
            if (!source || !sourceComplete || surface || event.data.surface?.exact !== true || event.data.surface.error !== 0) throw new GeometryError('invalid');
            surface = event.data.surface as GeometryPreviewData;
            if (!onLod) return;
            level = 0;
            model = { root: { name: '', meshes: [0], children: [] }, meshes: [{ name: '', positions: surface.positions, normals: surface.normals, groups: [] }] };
          } else if (!onLod || format === 'stl') throw new GeometryError('invalid');
          const result = modelScene(lods.admit(level, model));
          let closed = false;
          const lod = { level: level as GeometryLodLevel, scene: result.scene, bounds: result.bounds, dispose: () => { if (!closed) { closed = true; disposeScene([result.scene]); } } };
          if (performance.now() > deadline) { lod.dispose(); fail('timeout'); return; }
          try { onLod(lod); } catch (error) { lod.dispose(); throw error; }
        } catch (error) { fail(error instanceof GeometryError ? error.code : 'invalid'); }
        return;
      }
      if (event.data?.kind === 'stage') {
        if (Object.keys(event.data).length === 2) stage(event.data.stage);
        return;
      }
      try {
        if (event.data?.ok !== true) {
          const code = event.data?.code;
          fail(['invalid', 'limit', 'external', 'unsupported', 'empty'].includes(code) ? code : 'worker'); return;
        }
        if (source && !sourceComplete) { fail('invalid'); return; }
        admitting = true;
        const prepareStart = performance.now(), result = await prepareModelScene(event.data.model as GeometryModel, streamController.signal);
        admitting = false;
        if (finished) { disposeScene([result.scene]); return; }
        prepared = result;
        let disposed = false;
        const dispose = () => { if (!disposed) { disposed = true; finish(); disposeScene([result.scene]); } };
        const pending = event.data.pendingPreviews ?? [];
        try {
          if (!Array.isArray(pending)) throw new GeometryError('invalid');
          if (surface) {
            if (pending.length || event.data.model.meshes.length !== 1) throw new GeometryError('invalid');
            result.markPreviews([0]); result.setPreview(0, surface); surface = undefined;
          } else result.markPreviews(pending);
        }
        catch (error) { dispose(); throw error; }
        if (performance.now() > deadline) { dispose(); fail('timeout'); return; }
        delivered = true;
        let previewStarted = false;
        const startPreview = () => {
          if (finished || previewStarted || !pending.length || !worker) return;
          previewStarted = true;
          previewTimer = setTimeout(finish, Math.min(L.previewTimeoutMs, Math.max(0, deadline - performance.now())));
          try { worker.postMessage({ kind: 'preview-start' }); } catch { finish(); }
        };
        if (!pending.length) finish();
        resolve({ ...result, prepareStart, pendingPreview: pending.length > 0, ready, startPreview, dispose });
      } catch { fail('invalid'); }
    };
    const start = (module?: WebAssembly.Module) => {
      if (finished || signal?.aborted || !input || !worker) return;
      if (performance.now() > deadline) { fail('timeout'); return; }
      try { const copy = takeBytes?.() ?? input.slice(); input = undefined; takeBytes = undefined; dispatched = true; worker.postMessage({ bytes: copy, format, deadline: performance.timeOrigin + deadline, preparePreview: true, lod: !!onLod, ...(module ? { module } : {}) }, [copy.buffer]); }
      catch { fail('worker'); }
    };
    if (source) {
      dispatched = true;
      const streaming = source;
      const sourceFailed = (error: unknown) => {
        if (finished) return;
        finish(); reject(error);
      };
      try { void streaming.consume({
        start: metadata => {
          if (finished) throw new GeometryError('invalid');
          try { worker!.postMessage({ kind: 'stream-start', ...metadata, deadline: performance.timeOrigin + deadline }); }
          catch { throw new GeometryError('worker'); }
        },
        chunk: (data, offset) => new Promise<void>((resolve, reject) => {
          if (finished || acknowledgement || data.byteLength > 2 * 1024 * 1024) { reject(new GeometryError('invalid')); return; }
          acknowledgement = { offset, resolve, reject };
          try {
            // A range may be a subview of an owner's retained source. Transfer
            // only an exact page buffer; never detach or send its whole owner.
            const owned = data.byteOffset === 0 && data.byteLength === data.buffer.byteLength ? data : data.slice();
            worker!.postMessage({ kind: 'stream-chunk', data: owned, offset }, [owned.buffer]);
          }
          catch { acknowledgement = undefined; reject(new GeometryError('worker')); }
        }),
      }, streamController.signal).then(() => {
        if (finished) return;
        sourceComplete = true;
        try { worker!.postMessage({ kind: 'stream-end' }); } catch { fail('worker'); }
      }, sourceFailed); } catch (error) { sourceFailed(error); }
    } else if (format === 'stl') start();
    else {
      try {
        stage('initializing');
        const waitStart = performance.now();
        if (!finished) void cadCode().then(module => {
          if (finished) return;
          const name = 'geometry:cad-code-wait'; performance.clearMeasures(name); performance.measure(name, { start: waitStart }); start(module);
        }, () => { if (!finished) fail('worker'); });
      }
      catch { fail('worker'); }
    }
  });
}
