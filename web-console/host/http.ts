import { randomUUID } from 'node:crypto';
import { PreviewCancelled, type FilePreviewOperation } from '../shared/file-preview.ts';
import type { IncomingMessage, ServerResponse } from 'node:http';
import { settlementFailureKind, WorkspaceHostError, WorkspaceRegisteredElsewhere, type ProductHostWorkspaces } from '../shared/workspaces/host.ts';
import { AppServerRequestError, UncertainOutcomeError } from '../../tui/src/app-server/client.ts';
import { NativeFileReadError } from './file-read.ts';
import { acknowledgeFile, finishFile } from './file-response.ts';
import { SETTINGS_CHUNK_BASE64, SETTINGS_CHUNK_BODY } from '../shared/workspaces/settings-upload.ts';
import { FileObservationHttp } from './file-observation-http.ts';
/** Workspace authority only. The launcher carrier authenticates before this handler;
 * independently managed deployments supply their own browser authentication. */
export function workspaceHandler(host?: ProductHostWorkspaces) {
  type FileOperation = { id: string; scope: { authorityId: string; endpoint: string }; abort: AbortController };
  let document: FileOperation | undefined;
  const files = new Map<string, FileOperation>();
  const observations = new FileObservationHttp(host);
  type PreviewOwner = { scope: FileOperation['scope']; abort: AbortController; operation: FilePreviewOperation; deadline?: ReturnType<typeof setTimeout>; closing?: Promise<void> };
  const previews = new Map<string, PreviewOwner>();
  const retirePreview = (identity: string, owner: PreviewOwner) => owner.closing ??= (async () => {
    let settled = true;
    try { await owner.operation.close(); }
    catch (error) { settled = !settlementFailureKind(error); throw error; }
    finally { clearTimeout(owner.deadline); if (settled) previews.delete(identity); }
  })();
  return async (request: IncomingMessage, response: ServerResponse, next: () => void = () => { response.writeHead(404).end(); }) => {
    if (!request.url?.startsWith('/product-host/')) return next();
    try {
      if (!host) throw new Error('No Product Host configured');
      if (request.method !== 'POST' || request.headers['content-type'] !== 'application/json') throw new Error('Expected JSON POST');
      if (request.headers.origin && new URL(request.headers.origin).host !== request.headers.host) throw new Error('Cross-origin Host request refused');
      const chunks: Buffer[] = []; let size = 0;
      const limit = request.url === '/product-host/workflow' ? 32 * 1024 * 1024 + 65536
        : request.url === '/product-host/configuration-write' ? SETTINGS_CHUNK_BODY : 65536;
      for await (const chunk of request) {
        const bytes = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
        size += bytes.byteLength; if (size > limit) throw new Error('Host request too large');
        chunks.push(bytes);
      }
      const body = JSON.parse(Buffer.concat(chunks).toString('utf8'));
      if (!body || typeof body !== 'object' || Array.isArray(body)) throw new Error('Expected Host request object');
      const string = (key: string) => { if (typeof body[key] !== 'string') throw new Error(`Expected ${key}`); return body[key] as string; };
      const scope = () => {
        const value = body.scope;
        if (!value || typeof value !== 'object' || Array.isArray(value)
          || typeof value.authorityId !== 'string' || !value.authorityId
          || typeof value.endpoint !== 'string' || !URL.canParse(value.endpoint)) throw new Error('Expected Product Host scope');
        return { authorityId: value.authorityId as string, endpoint: value.endpoint as string };
      };
      let value: unknown;
      if (request.url.startsWith('/product-host/file-observe') && await observations.handle(request.url.slice('/product-host/'.length), body, scope(), response)) return;
      switch (request.url.slice('/product-host/'.length)) {
        case 'workbench': {
          if (!host.workbench || Object.keys(body).some(key => !['scope', 'call'].includes(key))) throw new Error('Workbench unavailable');
          if (['preview', 'office'].includes(body.call?.request?.kind)) throw new Error('File previews require the settled carrier');
          const abort = new AbortController();
          const closed = () => { if (!response.writableFinished) abort.abort(); };
          response.on('close', closed);
          try { value = await host.workbench(scope(), body.call, abort.signal); }
          finally { response.off('close', closed); }
          break;
        }
        case 'desktop-catalog':
          if (!host.desktopCatalog) throw new Error('Desktop unavailable on this Product Host');
          if (Object.keys(body).some(key => !['scope', 'refresh'].includes(key)) || typeof body.refresh !== 'boolean') throw new Error('Invalid desktop request');
          value = await host.desktopCatalog(scope(), body.refresh); break;
        case 'desktop-open':
          if (!host.openWorkspace) throw new Error('Desktop unavailable on this Product Host');
          if (Object.keys(body).some(key => !['scope', 'target', 'application'].includes(key))) throw new Error('Invalid desktop request');
          value = await host.openWorkspace(scope(), body.target, body.application); break;
        case 'document-preview':
          if (!host.previewDocument) throw new Error('preview_unavailable');
          {
            if (Object.keys(body).some(key => !['scope', 'request', 'operationId'].includes(key))
              || typeof body.operationId !== 'string' || !/^[a-f0-9-]{36}$/.test(body.operationId)) throw new Error('Invalid document operation');
            if (document) throw new Error('capacity');
            const owned = { id: body.operationId as string, scope: scope(), abort: new AbortController() };
            document = owned;
            const operation = owned.abort;
            const closed = () => { if (!response.writableFinished) operation.abort(); };
            response.on('close', closed);
            const boundary = acknowledgeFile(response, 'Document', owned.id);
            try {
              const result = await host.previewDocument(owned.scope, body.request, operation.signal);
              if (result.preview.kind === 'pdf') await finishFile(response, boundary, { ok: true, attachment: 'preview', value: { ...result, preview: { ...result.preview, data: null } } }, result.preview.data);
              else await finishFile(response, boundary, { ok: true, value: result });
            } catch (error) {
              await finishFile(response, boundary, { ok: false, message: String(error), kind: error instanceof WorkspaceHostError ? error.kind : undefined });
            } finally { response.off('close', closed); if (document === owned) document = undefined; }
            return;
          }
        case 'document-cancel': {
          if (Object.keys(body).some(key => !['scope', 'operationId'].includes(key)) || typeof body.operationId !== 'string') throw new Error('Invalid document cancellation');
          const captured = scope();
          if (document && document.id === body.operationId && document.scope.authorityId === captured.authorityId && document.scope.endpoint === captured.endpoint) document.abort.abort();
          break;
        }
        case 'preview-abort': {
          if (Object.keys(body).some(key => !['scope', 'identity'].includes(key))) throw new Error('Invalid preview cancellation');
          const identity = string('identity'), owner = previews.get(identity), captured = scope();
          if (owner && owner.scope.authorityId === captured.authorityId && owner.scope.endpoint === captured.endpoint) {
            owner.abort.abort();
            try { await retirePreview(identity, owner); }
            catch (error) { if (!(error instanceof PreviewCancelled)) throw error; }
          }
          break;
        }
        case 'preview-open':
        case 'preview-read':
        case 'preview-close': {
          const admittedAt = Date.now();
          const method = request.url.slice('/product-host/'.length);
          const allowed = method === 'preview-open' ? ['scope', 'operationId', 'source', 'read', 'call'] : ['scope', 'operationId', 'identity', 'range'];
          if (Object.keys(body).some(key => !allowed.includes(key)) || typeof body.operationId !== 'string' || !/^[a-f0-9-]{36}$/.test(body.operationId)) throw new Error('Invalid preview operation');
          if (files.size >= 2 || files.has(body.operationId)) throw new Error('capacity');
          const captured = scope();
          const owner = method === 'preview-open' ? undefined : previews.get(string('identity'));
          if (method !== 'preview-open' && (!owner || owner.scope.authorityId !== captured.authorityId || owner.scope.endpoint !== captured.endpoint)) throw new Error('Obsolete preview operation');
          if (method === 'preview-open' && previews.size >= 2) throw new Error('capacity');
          const physical: FileOperation = { id: body.operationId, scope: captured, abort: new AbortController() }; files.set(physical.id, physical);
          const canceled = () => { owner?.abort.abort(); };
          physical.abort.signal.addEventListener('abort', canceled, { once: true });
          const closed = () => { if (!response.writableFinished) physical.abort.abort(); }; response.on('close', closed);
          const boundary = acknowledgeFile(response, 'File', physical.id);
          try {
            if (method === 'preview-open') {
              const operation = body.source === 'delivery' && host.openDeliveryPreview ? await host.openDeliveryPreview(captured, body.read, physical.abort.signal)
                : body.source === 'workspace' && host.openWorkspacePreview ? await host.openWorkspacePreview(captured, body.call, physical.abort.signal) : undefined;
              if (!operation) throw new Error('Preview operation unavailable');
              const identity = randomUUID(), retained: PreviewOwner = { scope: captured, abort: physical.abort, operation };
              previews.set(identity, retained);
              retained.deadline = setTimeout(() => retained.abort.abort(), Math.max(0, 60_000 - (Date.now() - admittedAt))); retained.deadline.unref();
              const retire = () => { void retirePreview(identity, retained).catch(() => {}); };
              physical.abort.signal.addEventListener('abort', retire, { once: true });
              if (physical.abort.signal.aborted) { await retirePreview(identity, retained); throw new Error('Obsolete preview operation'); }
              await finishFile(response, boundary, { ok: true, value: { identity, version: operation.version, bytes: operation.bytes, file: operation.file, nativeStep: operation.nativeStep } });
            } else if (method === 'preview-read') {
              const value = await owner!.operation.read(body.range, physical.abort.signal);
              await finishFile(response, boundary, { ok: true, attachment: 'data', value: { ...value, data: null } }, value.data);
            } else {
              await retirePreview(body.identity, owner!); await finishFile(response, boundary, { ok: true, value: null });
            }
          } catch (error) {
            await finishFile(response, boundary, { ok: false, message: String(error), kind: error instanceof WorkspaceHostError ? error.kind : undefined,
              nativeError: error instanceof NativeFileReadError ? error.error : undefined });
          } finally { physical.abort.signal.removeEventListener('abort', canceled); response.off('close', closed); files.delete(physical.id); }
          return;
        }
        case 'workbench-preview':
        case 'file-read':
          {
            const workspace = request.url.endsWith('/workbench-preview');
            if (workspace ? !host.workbench || !['preview', 'office'].includes(body.call?.request?.kind) : !host.readDelivery) throw new Error('File preview unavailable on this Product Host');
            if (Object.keys(body).some(key => !['scope', workspace ? 'call' : 'read', 'operationId'].includes(key))
              || typeof body.operationId !== 'string' || !/^[a-f0-9-]{36}$/.test(body.operationId)) throw new Error('Invalid file operation');
            if (files.size >= 2 || files.has(body.operationId)) throw new Error('capacity');
            const owned: FileOperation = { id: body.operationId, scope: scope(), abort: new AbortController() };
            files.set(owned.id, owned);
            const closed = () => { if (!response.writableFinished) owned.abort.abort(); };
            response.on('close', closed);
            const boundary = acknowledgeFile(response, workspace ? 'Workbench' : 'File', owned.id);
            try {
              if (workspace) {
                const result = await host.workbench!(owned.scope, body.call, owned.abort.signal);
                if (!result.preview) throw new Error('Invalid workspace preview');
                await finishFile(response, boundary, { ok: true, attachment: 'workspace-preview', value: { ...result, preview: { ...result.preview, data: null } } }, result.preview.data);
              } else {
                const result = await host.readDelivery!(owned.scope, body.read, owned.abort.signal);
                await finishFile(response, boundary, { ok: true, attachment: 'data', value: { ...result, data: null } }, result.data);
              }
            } catch (error) {
              await finishFile(response, boundary, { ok: false, message: String(error), kind: error instanceof WorkspaceHostError ? error.kind : undefined,
                nativeError: error instanceof AppServerRequestError || error instanceof NativeFileReadError ? error.error : undefined });
            } finally { response.off('close', closed); files.delete(owned.id); }
            return;
          }
        case 'workbench-cancel':
        case 'file-cancel': {
          if (Object.keys(body).some(key => !['scope', 'operationId'].includes(key)) || typeof body.operationId !== 'string') throw new Error('Invalid file cancellation');
          const captured = scope(), owned = files.get(body.operationId);
          if (owned && owned.scope.authorityId === captured.authorityId && owned.scope.endpoint === captured.endpoint) owned.abort.abort();
          break;
        }
        case 'list': value = await host.listWorkspaces(); break;
        case 'browse-info':
        case 'list-directory':
        case 'create-directory':
        case 'inspect-template':
        case 'create-managed-workspace':
        case 'lookup-managed-workspace':
        case 'register-workspace': {
          const abort = new AbortController();
          const closed = () => { if (!response.writableFinished) abort.abort(); };
          response.once('close', closed);
          if (response.destroyed) closed();
          try {
            const captured = scope(), signal = abort.signal;
            switch (request.url.slice('/product-host/'.length)) {
              case 'browse-info': value = await host.workspaceBrowseInfo?.(captured, signal); break;
              case 'list-directory': value = await host.listClientDirectory?.(captured, string('path'), body.filter === undefined ? undefined : string('filter'), signal, body.cursor === undefined ? undefined : string('cursor')); break;
              case 'create-directory': value = await host.createClientDirectory?.(captured, string('parent'), string('name'), signal); break;
              case 'inspect-template': value = await host.inspectTemplate?.(captured, string('id'), signal); break;
              case 'create-managed-workspace': {
                if (body.parent !== undefined && (typeof body.parent?.path !== 'string' || typeof body.parent.identity?.device !== 'string' || typeof body.parent.identity.inode !== 'string')) throw new Error('Expected a selected folder');
                if ((body.sourceId === undefined) !== (body.revision === undefined)) throw new Error('Expected a reviewed Workspace template');
                value = await host.createManagedWorkspace?.(captured, {
                  operationId: string('operationId'), displayName: string('displayName'),
                  parent: body.parent,
                  ...(body.sourceId === undefined ? {} : { sourceId: string('sourceId'), revision: string('revision') }),
                }, signal);
                break;
              }
              case 'lookup-managed-workspace': value = await host.lookupManagedWorkspace?.(captured, string('operationId'), signal); break;
              case 'register-workspace': value = await host.registerClientWorkspace?.(captured, string('path'), body.displayName === undefined ? undefined : string('displayName'), signal); break;
            }
            if (value === undefined) throw new WorkspaceHostError('Workspace management is unavailable', 'unavailable');
          } finally { response.off('close', closed); }
          break;
        }
        case 'set-template-eligibility':
          if (!host.setTemplateEligibility || typeof body.eligible !== 'boolean') throw new Error('Invalid Workspace publication');
          value = await host.setTemplateEligibility(scope(), string('id'), body.eligible, body.eligible ? string('revision') : undefined);
          break;
        case 'delete-managed-workspace':
          if (!host.deleteManagedWorkspace) throw new Error('Managed Workspace deletion unavailable');
          value = await host.deleteManagedWorkspace(scope(), string('id'));
          break;
        case 'rename': value = await host.renameWorkspace(scope(), string('id'), string('displayName')); break;
        case 'reorder': value = await host.reorderWorkspace(scope(), string('id'), body.before === undefined ? undefined : string('before')); break;
        case 'select': value = await host.selectWorkspace(scope(), string('id'), body.intent); break;
        case 'remove': value = await host.removeWorkspace(scope(), string('id')); break;
        case 'resolve': value = await host.resolveWorkspace(string('id'), string('endpoint')); break;
        case 'configuration-begin': {
          if (!host.settingsUpload || !Number.isSafeInteger(body.byte_length) || body.byte_length <= 0
            || !/^[a-f0-9]{64}$/.test(string('sha256')) || !string('expected_revision')) throw new Error('Invalid settings upload');
          value = await host.settingsUpload.begin({ id: string('id'), endpoint: string('endpoint'),
            expected_directory: body.expected_directory === undefined ? undefined : string('expected_directory'),
            expected_revision: body.expected_revision, byte_length: body.byte_length, sha256: body.sha256 });
          break;
        }
        case 'configuration-write':
        case 'configuration-abort':
        case 'configuration-commit': {
          const upload_id = string('upload_id');
          if (!host.settingsUpload || !/^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/.test(upload_id)) throw new Error('Invalid settings upload');
          if (request.url === '/product-host/configuration-abort') {
            value = await host.settingsUpload.abort({ upload_id });
          } else if (request.url === '/product-host/configuration-commit') {
            value = await host.settingsUpload.commit({ upload_id, id: string('id'), endpoint: string('endpoint'), expected_directory: string('expected_directory') });
          } else {
            const data = string('data');
            if (Object.keys(body).length !== 3 || !Number.isSafeInteger(body.offset) || body.offset < 0
              || !data || data.length > SETTINGS_CHUNK_BASE64) throw new Error('Invalid settings chunk');
            value = await host.settingsUpload.write({ upload_id, offset: body.offset, data });
          }
          break;
        }
        case 'configuration':
          if (!host.configureWorkspace) throw new Error('Workspace configuration is unavailable on this Host');
          if (!body.operation || typeof body.operation !== 'object' || Array.isArray(body.operation) || body.operation.kind === 'write'
            || body.operation.expected_directory !== undefined && (typeof body.operation.expected_directory !== 'string' || !body.operation.expected_directory)) throw new Error('Invalid Workspace configuration operation');
          value = await host.configureWorkspace(string('id'), string('endpoint'), body.operation); break;
        case 'plugin-configuration':
          if (!host.configureWorkspacePlugins || !body.operation || typeof body.operation !== 'object' || Array.isArray(body.operation)
            || (body.operation.expected_directory !== undefined && (typeof body.operation.expected_directory !== 'string' || !body.operation.expected_directory))) {
            throw new Error('Invalid Workspace Plugin operation');
          }
          value = await host.configureWorkspacePlugins(string('id'), string('endpoint'), body.operation); break;
        case 'workflow':
          if (!host.workflowWorkspace || Object.keys(body).some(key => !['scope', 'native', 'id', 'operation'].includes(key))) throw new Error('Workflow authoring is unavailable on this Host');
          {
            const native = string('native');
            if (!native || native.length > 256) throw new Error('Expected native App Server authority');
            if (body.operation?.kind !== 'tool_catalog') {
              value = await host.workflowWorkspace(scope(), native, string('id'), body.operation);
            } else {
              const abort = new AbortController();
              const closed = () => { if (!response.writableFinished) abort.abort(); };
              response.once('close', closed);
              if (response.destroyed) closed();
              try { value = await host.workflowWorkspace(scope(), native, string('id'), body.operation, abort.signal); }
              catch (error) { if (!abort.signal.aborted) throw error; }
              finally { response.off('close', closed); }
              if (abort.signal.aborted) return;
            }
          }
          break;
        case 'classify': {
          if (!Array.isArray(body.cwds) || body.cwds.some((cwd: unknown) => typeof cwd !== 'string')) throw new Error('Expected bounded cwds');
          value = await host.classifyLocations(body.cwds, string('endpoint'), body.authorityId === undefined ? undefined : string('authorityId')); break;
        }
        default: throw new Error('Unknown Host operation');
      }
      response.writeHead(200, { 'Content-Type': 'application/json', 'Cache-Control': 'no-store' }).end(JSON.stringify(value ?? null));
    } catch (error) {
      response.writeHead(400, { 'Content-Type': 'application/json', 'Cache-Control': 'no-store' }).end(JSON.stringify({
        message: String(error),
        kind: error instanceof WorkspaceHostError ? error.kind : undefined,
        registeredPath: error instanceof WorkspaceRegisteredElsewhere ? error.registeredPath : undefined,
        nativeError: error instanceof AppServerRequestError || error instanceof NativeFileReadError ? error.error : undefined,
        uncertain: error instanceof UncertainOutcomeError || (error instanceof WorkspaceHostError && error.uncertain),
      }));
    }
  };
}
