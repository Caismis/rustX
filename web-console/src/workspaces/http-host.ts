import { localeController } from '../locale/controller';
import { translator } from '../locale/translation';
import { carrierFetch } from '../carrier/http.ts';
import { writeWorkspaceSettings } from '../../shared/workspaces/settings-upload.ts';
import { randomUuid } from '../../../protocol/app-server/random';
import { fileResponse } from './file-response';
import { FILE_PREVIEW_LIMITS } from '../../shared/file-preview.ts';
import { FileObservationFeed } from './file-observation';
import { WorkspaceHostError, WorkspaceRegisteredElsewhere, settlementFailureKind, validateLocations, type ProductHostWorkspaces, type WorkspaceAuthorityScope, type WorkspaceCatalog, type WorkspaceConfigurationOperation, type WorkspaceConfigurationResult, type WorkspacePluginOperation, type WorkspacePluginResult, type DeliveryRead, type DeliveryBytes, type WorkflowHostOperation, type WorkflowHostResult } from '../../shared/workspaces/host.ts';

export class HttpWorkspaceHost implements ProductHostWorkspaces {
  private observations?: FileObservationFeed;
  constructor(private readonly base = '/product-host') {}
  async observeDelivery(scope: WorkspaceAuthorityScope, read: DeliveryRead, file: import('../../../protocol/app-server/v110.ts').SessionFileReference, changed: () => void, signal: AbortSignal): Promise<import('../../shared/file-observation.ts').PreviewObservation> {
    return this.observeFile(scope, { read, file }, changed, signal);
  }
  observeWorkspaceFile(scope: WorkspaceAuthorityScope, call: import('../../shared/workspaces/workbench.ts').WorkbenchCall, changed: () => void, signal: AbortSignal) {
    return this.observeFile(scope, { call }, changed, signal);
  }
  private async observeFile(scope: WorkspaceAuthorityScope, coordinates: unknown, changed: () => void, signal: AbortSignal): Promise<import('../../shared/file-observation.ts').PreviewObservation> {
    signal.throwIfAborted();
    const operationId = randomUuid();
    let feed = this.observations;
    if (!feed || feed.scope.authorityId !== scope.authorityId || feed.scope.endpoint !== scope.endpoint) {
      const created = new FileObservationFeed(this.base, scope, () => { if (this.observations === created) this.observations = undefined; });
      feed = this.observations = created;
    }
    const record = feed.add(operationId, () => { if (!signal.aborted) changed(); });
    let cancel: Promise<void> | undefined;
    const abort = () => { cancel ??= this.call<void>('file-observe-cancel', { scope, operationId }); void cancel.catch(() => {}); };
    let dispatched = false;
    try {
      await feed.ready; signal.throwIfAborted();
      let response: Response;
      dispatched = true;
      try { response = await carrierFetch(`${this.base}/file-observe`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ scope, ...coordinates as object, channelId: feed.id, operationId }) }); }
      catch { throw new WorkspaceHostError('File observation settlement unavailable', 'file_settlement_unknown'); }
      if (!response.ok) { dispatched = false; throw await responseFailure(response); }
      if (response.headers.get('X-Rustx-Observation-Operation') !== operationId) throw new WorkspaceHostError('File observation settlement unavailable', 'file_settlement_unknown');
      signal.addEventListener('abort', abort, { once: true }); if (signal.aborted) abort();
      const result = await response.json().catch(() => { throw new WorkspaceHostError('File observation settlement unavailable', 'file_settlement_unknown'); });
      if (!result.ok) throw hostFailure(result);
      if (typeof result.version !== 'string' || !result.version) throw new Error('Invalid observation version');
      if (signal.aborted || record.ended) { await record.done; feed.assertRetired(record); throw signal.reason ?? new Error('File observation unavailable'); }
      const captured = feed;
      void record.done.then(() => signal.removeEventListener('abort', abort));
      return { version: result.version, done: record.done, close: async () => { abort(); await record.done; captured.assertRetired(record); } };
    } catch (error) {
      signal.removeEventListener('abort', abort);
      if (dispatched) { abort(); if (!settlementFailureKind(error)) await record.done; }
      feed.release(operationId); throw error;
    }
  }
  private async call<T>(method: string, body: unknown = {}, signal?: AbortSignal, keepalive = false): Promise<T> {
    const response = await carrierFetch(`${this.base}/${method}`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body), signal, keepalive });
    if (!response.ok) throw await responseFailure(response);
    return response.json();
  }
  workbench = (scope: WorkspaceAuthorityScope, call: import('../../shared/workspaces/workbench').WorkbenchCall, signal?: AbortSignal) => ['preview', 'office'].includes(call.request.kind)
    ? this.settledFileCall<import('../../shared/workspaces/workbench').WorkbenchResult>('workbench', scope, call, signal)
    : this.call<import('../../shared/workspaces/workbench').WorkbenchResult>('workbench', { scope, call }, signal);
  desktopCatalog = (scope: WorkspaceAuthorityScope, refresh = false) => this.call<import('../../shared/workspaces/desktop.ts').DesktopCatalog>('desktop-catalog', { scope, refresh });
  openWorkspace = async (scope: WorkspaceAuthorityScope, target: import('../../shared/workspaces/desktop.ts').DesktopTarget, application: import('../../shared/workspaces/desktop.ts').DesktopAppId) => {
    try { return await this.call<import('../../shared/workspaces/desktop.ts').DesktopLaunch>('desktop-open', { scope, target, application }); }
    catch (cause) {
      if (cause instanceof WorkspaceHostError) throw cause;
      throw new WorkspaceHostError('Launch acknowledgement lost; the application may have started. Check the Host desktop before trying again.', undefined, true);
    }
  };
  listWorkspaces = (signal?: AbortSignal) => this.call<WorkspaceCatalog>('list', {}, signal);
  /** File reads and derivations must retain their HTTP response until physical
   * Host settlement; fetch cancellation is not a settlement witness. */
  private async settledFileCall<T>(kind: 'document' | 'file' | 'workbench', scope: WorkspaceAuthorityScope, coordinates: unknown, signal?: AbortSignal, previewMethod?: string): Promise<T> {
    signal?.throwIfAborted();
    const operationId = randomUuid(), method = previewMethod ?? (kind === 'document' ? 'document-preview' : kind === 'workbench' ? 'workbench-preview' : 'file-read');
    const unknown = kind === 'workbench' ? 'document_settlement_unknown' : `${kind}_settlement_unknown`;
    let response: Response;
    try {
      response = await carrierFetch(`${this.base}/${method}`, { method: 'POST', headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(previewMethod ? { scope, operationId, ...coordinates as object } : { scope, operationId, [kind === 'document' ? 'request' : kind === 'workbench' ? 'call' : 'read']: coordinates }) });
    } catch { throw new WorkspaceHostError('File operation settlement unavailable', unknown); }
    if (!response.ok) throw await responseFailure(response);
    if (response.headers.get(`X-Rustx-${kind}-Operation`) !== operationId) throw new WorkspaceHostError('File operation settlement unavailable', unknown);
    let cancellation: Promise<void> | undefined;
    const cancel = () => {
      cancellation ??= this.call<void>(`${kind}-cancel`, { scope, operationId });
      void cancellation.catch(() => {});
    };
    signal?.addEventListener('abort', cancel, { once: true });
    if (signal?.aborted) cancel();
    try {
      let result: { ok: boolean; value?: T } & HostFailure;
      try { result = await fileResponse(response, kind === 'file' ? FILE_PREVIEW_LIMITS.fileBytes : FILE_PREVIEW_LIMITS.convertedPdfBytes, signal) as typeof result; }
      catch { throw new WorkspaceHostError('File operation settlement unavailable', unknown); }
      if (!result || typeof result.ok !== 'boolean' || (result.ok && result.value === undefined)) {
        throw new WorkspaceHostError('File operation settlement unavailable', unknown);
      }
      const failure = hostFailure(result);
      if (settlementFailureKind(failure)) throw failure;
      if (previewMethod !== 'preview-open' || !result.ok) signal?.throwIfAborted();
      if (!result.ok || result.value === undefined) throw hostFailure(result);
      return result.value;
    } finally { signal?.removeEventListener('abort', cancel); }
  }
  previewDocument = (scope: WorkspaceAuthorityScope, request: import('../../shared/documents.ts').DocumentRequest, signal?: AbortSignal) =>
    this.settledFileCall<import('../../shared/documents.ts').DocumentResult>('document', scope, request, signal);
  readDelivery = (scope: WorkspaceAuthorityScope, read: DeliveryRead, signal?: AbortSignal) =>
    this.settledFileCall<DeliveryBytes>('file', scope, read, signal);
  openDeliveryPreview = (scope: WorkspaceAuthorityScope, read: DeliveryRead, signal: AbortSignal) => this.openPreview(scope, { source: 'delivery', read }, signal);
  openWorkspacePreview = (scope: WorkspaceAuthorityScope, call: import('../../shared/workspaces/workbench.ts').WorkbenchCall, signal: AbortSignal) => this.openPreview(scope, { source: 'workspace', call }, signal);
  private async openPreview(scope: WorkspaceAuthorityScope, coordinates: object, signal: AbortSignal): Promise<import('../../shared/file-preview.ts').FilePreviewOperation> {
    const bound = await this.settledFileCall<Pick<import('../../shared/file-preview.ts').FilePreviewOperation, 'version' | 'bytes' | 'file' | 'nativeStep'> & { identity: string }>('file', scope, coordinates, signal, 'preview-open');
    if (!/^[a-f0-9-]{36}$/.test(bound.identity) || !bound.version || !Number.isSafeInteger(bound.bytes) || bound.bytes < 0) throw new Error('Invalid preview operation');
    let closing: Promise<void> | undefined, cancellation: Promise<void> | undefined;
    const abort = () => {
      cancellation ??= this.call<void>('preview-abort', { scope, identity: bound.identity }, AbortSignal.timeout(10_000))
        .catch(error => {
          if (error instanceof WorkspaceHostError) throw error;
          throw new WorkspaceHostError('Preview cancellation settlement unavailable', 'file_settlement_unknown');
        });
      void cancellation.catch(() => {}); return cancellation;
    };
    const canceled = () => { void abort(); };
    signal.addEventListener('abort', canceled, { once: true });
    if (signal.aborted) {
      // Open's physical success is already acknowledged. Abort retires this idle
      // owner without starting an unadmitted final validation read.
      try { await abort(); }
      finally { signal.removeEventListener('abort', canceled); }
      signal.throwIfAborted();
    }
    return { ...bound,
      read: (range, active = signal) => {
        if (closing) return Promise.reject(new Error('Obsolete preview operation'));
        return this.settledFileCall<import('../../shared/file-preview.ts').FileBytes>('file', scope, { identity: bound.identity, range }, AbortSignal.any([signal, active]), 'preview-read');
      },
      close: () => closing ??= (signal.aborted ? abort() : this.settledFileCall<void>('file', scope, { identity: bound.identity }, undefined, 'preview-close')).finally(() => signal.removeEventListener('abort', canceled)),
    };
  }
  configureWorkspace = async (id: string, endpoint: string, operation: WorkspaceConfigurationOperation) => {
    if (operation.kind === 'write') {
      const commit = await writeWorkspaceSettings({
        begin: body => this.call('configuration-begin', body),
        write: body => this.call('configuration-write', body),
        commit: body => this.call('configuration-commit', body),
        abort: body => this.call('configuration-abort', body),
      }, id, endpoint, operation);
      return { kind: 'write' as const, commit };
    }
    try { return await this.call<WorkspaceConfigurationResult>('configuration', { id, endpoint, operation }); }
    catch (cause) {
      if (cause instanceof WorkspaceHostError || operation.kind !== 'transfer') throw cause;
      throw new WorkspaceHostError('Resource transfer acknowledgement lost', undefined, true);
    }
  };
  configureWorkspacePlugins = async (id: string, endpoint: string, operation: WorkspacePluginOperation) => {
    try { return await this.call<WorkspacePluginResult>('plugin-configuration', { id, endpoint, operation }); }
    catch (cause) {
      if (cause instanceof WorkspaceHostError || (operation.kind !== 'plugin_write' && operation.kind !== 'plugin_refresh')) throw cause;
      throw new WorkspaceHostError('Plugin operation acknowledgement lost', undefined, true);
    }
  };
  workflowWorkspace = async (scope: WorkspaceAuthorityScope, native: string, id: string, operation: WorkflowHostOperation, signal?: AbortSignal) => {
    try { return await this.call<WorkflowHostResult>('workflow', { scope, native, id, operation }, operation.kind === 'tool_catalog' ? signal : undefined); }
    catch (cause) {
      if (cause instanceof WorkspaceHostError || operation.kind !== 'write') throw cause;
      throw new WorkspaceHostError('Workflow write acknowledgement lost; reread the file before editing.', undefined, true);
    }
  };
  workspaceBrowseInfo: NonNullable<ProductHostWorkspaces['workspaceBrowseInfo']> = (scope, signal) =>
    this.call('browse-info', { scope }, signal);
  listClientDirectory: NonNullable<ProductHostWorkspaces['listClientDirectory']> = (scope, path, filter, signal, cursor) =>
    this.call('list-directory', { scope, path, filter, cursor }, signal);
  createClientDirectory: NonNullable<ProductHostWorkspaces['createClientDirectory']> = (scope, parent, name, signal) =>
    this.workspaceMutation('create-directory', { scope, parent, name }, signal);
  inspectTemplate: NonNullable<ProductHostWorkspaces['inspectTemplate']> = (scope, id, signal) =>
    this.call('inspect-template', { scope, id }, signal);
  setTemplateEligibility: NonNullable<ProductHostWorkspaces['setTemplateEligibility']> = (scope, id, eligible, revision) =>
    this.workspaceMutation('set-template-eligibility', { scope, id, eligible, revision });
  createManagedWorkspace: NonNullable<ProductHostWorkspaces['createManagedWorkspace']> = (scope, request, signal) =>
    this.workspaceMutation('create-managed-workspace', { scope, ...request }, signal);
  lookupManagedWorkspace: NonNullable<ProductHostWorkspaces['lookupManagedWorkspace']> = (scope, operationId, signal) =>
    this.call('lookup-managed-workspace', { scope, operationId }, signal);
  deleteManagedWorkspace: NonNullable<ProductHostWorkspaces['deleteManagedWorkspace']> = (scope, id) =>
    this.workspaceMutation('delete-managed-workspace', { scope, id });
  registerClientWorkspace: NonNullable<ProductHostWorkspaces['registerClientWorkspace']> = (scope, path, displayName, signal) =>
    this.workspaceMutation('register-workspace', { scope, path, displayName }, signal);
  private async workspaceMutation<T>(method: string, body: unknown, signal?: AbortSignal): Promise<T> {
    signal?.throwIfAborted();
    try { return await this.call(method, body, signal); }
    catch (error) {
      if (error instanceof WorkspaceHostError) throw error;
      throw new WorkspaceHostError('Workspace mutation acknowledgement lost', 'unavailable', true);
    }
  }
  renameWorkspace = (scope: WorkspaceAuthorityScope, id: string, displayName: string) => this.call<void>('rename', { scope, id, displayName });
  reorderWorkspace = (scope: WorkspaceAuthorityScope, id: string, before?: string) => this.call<void>('reorder', { scope, id, before });
  selectWorkspace = (scope: WorkspaceAuthorityScope, id: string, intent: import('../../shared/workspaces/host.ts').WorkspaceSelectionIntent) => this.call<void>('select', { scope, id, intent }, undefined, true);
  removeWorkspace = (scope: WorkspaceAuthorityScope, id: string) => this.workspaceMutation<void>('remove', { scope, id });
  resolveWorkspace = (id: string, endpoint: string) => this.call<{ cwd: string }>('resolve', { id, endpoint });
  classifyLocations = async (cwds: readonly string[], endpoint: string, authorityId?: string, signal?: AbortSignal) => {
    const result = await this.call<unknown>('classify', { cwds, endpoint, authorityId }, signal);
    validateLocations(result, cwds.length);
    return result;
  };
}

async function responseFailure(response: Response) {
  if (response.status === 401) return new WorkspaceHostError(translator(localeController.getSnapshot().active)('settings:connection.auth-required'), 'browser_authentication_required');
  return hostFailure(await response.json());
}

interface HostFailure { registeredPath?: string; message?: unknown; kind?: string; uncertain?: boolean; nativeError?: { message?: string; data?: import('../../../protocol/app-server/v110.ts').ErrorData } }
function hostFailure(failure: HostFailure) {
  if (failure.kind === 'registered-elsewhere' && typeof failure.registeredPath === 'string') return new WorkspaceRegisteredElsewhere(failure.registeredPath);
  const nativeError = failure.nativeError ?? (() => {
    if (typeof failure.message !== 'string') return undefined;
    try { return JSON.parse(failure.message).nativeError; } catch { return undefined; }
  })();
  if (nativeError) return new WorkspaceHostError(nativeError.message ?? String(nativeError), nativeError.data?.kind, false, nativeError.data);
  if (failure.uncertain) return new WorkspaceHostError(String(failure.message), undefined, true);
  return new WorkspaceHostError(`Workspace Host: ${failure.message}`, failure.kind);
}
