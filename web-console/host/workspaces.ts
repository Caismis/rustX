import { checkWorkflowDocument, readWorkflowSource, withWorkflowDocument, type WorkflowRequest } from '../../protocol/app-server/workflow-documents.ts';
import { analysisMatches } from '../../protocol/app-server/workflow-analysis.ts';
import { OfficeDocuments } from './documents/operation.ts';
import { observeTerminalOwnership } from './terminal-ownership.ts';
import { WorkspaceTerminals, WorkspaceDirectories, withWorkspacePath, type WorkspaceRoot } from './workbench.ts';
import { OfficeSettlementError } from './documents/office-cgroup.ts';
import { closeSync, readFileSync, writeFileSync, renameSync, statSync, fstatSync, existsSync } from 'node:fs';
import { isAbsolute, join, relative, resolve } from 'node:path';
import { createHash, randomUUID } from 'node:crypto';
import { writeWorkspaceSettings, type SettingsUpload } from '../shared/workspaces/settings-upload.ts';
import { sameEndpoint } from '../shared/workspaces/endpoint.ts';
import { settlementFailureKind, WorkspaceHostError, WorkspaceRegisteredElsewhere, type WorkspaceLaunchFailure } from '../shared/workspaces/host.ts';
import type { ManagedWorkspaceLookup, ManagedWorkspaceRequest, ProductHostWorkspace, ProductHostWorkspaces, WorkspaceAuthorityScope, WorkspaceCatalog,  SessionLocation, WorkspaceConfigurationOperation, WorkspaceConfigurationResult, WorkspaceConfigurationReread, WorkspacePluginOperation, WorkspacePluginResult, WorkflowHostOperation, WorkflowHostResult, WorkflowReread } from '../shared/workspaces/host.ts';
import { AppServerClient, AppServerRequestError } from '../../tui/src/app-server/client.ts';
import { WebSocketTransport } from '../../tui/src/app-server/websocket-transport.ts';
import { DesktopAdapter } from './desktop.ts';
import { readDesktopSession } from './desktop-session.ts';
import type { DesktopAppId, DesktopTarget, DesktopCatalog } from '../shared/workspaces/desktop.ts';
import type { WorkbenchCall, WorkbenchResult } from '../shared/workspaces/workbench.ts';
import { NativeFileReadError, readNativeDelivery, readNativeSource, openNativeDeliveryPreview, validDeliveryLocator, validateDeliveryRead, validateDeliveryObservation } from './file-read.ts';

import type { DocumentRequest, DocumentResult } from '../shared/documents.ts';
import { FILE_PREVIEW_LIMITS, PreviewCancelled, validateFileRead, type FilePreviewOperation } from '../shared/file-preview.ts';
import { observeFile } from './file-observation.ts';
import { sameSessionFile } from '../shared/session-file-identity.ts';
import { readWorkspacePreview, openWorkspaceBytePreview, openPreviewPath } from './workspace-preview.ts';
import { observeNativeDelivery } from './native-file-observation.ts';
import { workspaceRequest, type ClientWorkspace } from './workspace-picker.ts';
import type { ClientBrowseInfo, ClientDirectory } from '../shared/workspaces/host.ts';
import { NativeStepPreview, type StepPreviewConverterConfig } from './step-preview.ts';

export interface LocalHostConfig {
  /** Operator attests native runtime and Host share the same filesystem namespace. */
  nativeFilesystem?: 'shared';
  /** Explicit launcher-owned native process supervisor, never browser input. */
  terminalSupervisor?: string;
  /** Linux Workbench opt-in, configured by the Host operator. */
  stepPreviewConverter?: StepPreviewConverterConfig;
  transportToken?: string;
  /** Launcher-provisioned secret for native file reads. Never sent to browser. */
  productHostToken?: string;
  endpoint: string;
  /** Operator-owned file outside the browser and rustX runtime root. */
  metadataFile: string;
  /** Explicit launch selections, resolved by the Client after App Server startup. */
  initialWorkspaces?: readonly string[];
}

export async function startLocalWorkspaceHost(config: LocalHostConfig, desktop?: DesktopAdapter): Promise<LocalWorkspaceHost> {
  const host = new LocalWorkspaceHost(config, desktop);
  await host.registerInitialWorkspaces();
  return host;
}
type WorkspacePreference = { id: string; displayName?: string; selected?: true };
type Registration = WorkspacePreference & Pick<ClientWorkspace, 'path' | 'identity' | 'removing'> & Pick<ProductHostWorkspace, 'managed' | 'templateEligible'> & { displayName: string; location: string };
function registration(row: ClientWorkspace, preference?: WorkspacePreference): Registration {
  return {
    ...preference, id: row.id, location: row.id, path: row.path, identity: row.identity,
    displayName: preference?.displayName ?? row.display_name, templateEligible: row.template_eligible,
    ...(row.operation_id ? { managed: { operationId: row.operation_id, sourceId: row.source_workspace_id, sourceName: row.source_name } } : {}),
    ...(row.removing ? { removing: true } : {}),
  };
}
export class LocalWorkspaceHost implements ProductHostWorkspaces {
  private readonly terminals: WorkspaceTerminals;
  private readonly directories = new WorkspaceDirectories();
  private terminalObserver?: Promise<() => Promise<void>>;
  private terminalFailure?: unknown;
  private terminalObserverEnded = false;
  private closing?: Promise<void>;
  private documentReads = new Set<AbortController>();
  private readonly documents = new OfficeDocuments();
  private readonly stepPreview?: NativeStepPreview;
  private fileReads = new Set<AbortController>();
  private previewOwners = new Map<AbortController, string | undefined>();
  private previewRetirements = new Set<Promise<void>>();
  private fileObservations = new Set<AbortController>();
  private fileObservationTasks = new Set<Promise<void>>();
  private fileHints = new Map<AbortController, { session: string; changed: () => void }>();
  private fileOwnership?: Promise<() => Promise<void>>;
  private fileOwnershipLost = false;
  private closed = false;
  private readonly authorityId = randomUUID();
  private registrations: Registration[] = [];
  private preferences: WorkspacePreference[] = [];
  private readonly selections = new Map<string, number>();
  private readonly config: LocalHostConfig;
  private readonly desktop: DesktopAdapter;
  private readonly readSession: typeof readDesktopSession;
  private readonly observeTerminals: typeof observeTerminalOwnership;
  private readonly workspaceLifetime = new AbortController();
  private readonly workspaceExchange: typeof workspaceRequest;
  constructor(config: LocalHostConfig, desktop = new DesktopAdapter(), readSession = readDesktopSession,
    observeTerminals = observeTerminalOwnership, workspaceExchange = workspaceRequest) {
    this.observeTerminals = observeTerminals;
    this.workspaceExchange = workspaceExchange;
    this.terminals = new WorkspaceTerminals(config.terminalSupervisor);
    this.desktop = desktop; this.readSession = readSession;
    this.config = config;
    if (config.stepPreviewConverter) this.stepPreview = new NativeStepPreview(config.stepPreviewConverter);
    if (!isAbsolute(config.metadataFile)) throw new Error('Host metadataFile must be absolute');
    if (existsSync(config.metadataFile)) {
      const rows: unknown = JSON.parse(readFileSync(config.metadataFile, 'utf8'));
      if (!Array.isArray(rows)) throw new Error('Invalid Host workspace preferences');
      this.preferences = rows.filter(row => row && typeof row.id === 'string'
        && !('root' in row) && !('folder' in row) && !('location' in row));
      this.savePreferences(this.preferences);
    }
  }
  private savePreferences(rows: WorkspacePreference[]) {
    const temporary = `${this.config.metadataFile}.${randomUUID()}.tmp`;
    writeFileSync(temporary, JSON.stringify(rows), { mode: 0o600 });
    renameSync(temporary, this.config.metadataFile);
    this.preferences = rows;
  }
  private commit(rows: Registration[]) {
    this.savePreferences(rows.map(({ id, displayName, selected }) => ({ id, displayName, selected })));
    this.registrations = rows;
  }
  private requestWorkspace<T>(request: { operation: string } & Record<string, unknown>, signal?: AbortSignal) {
    if (!this.config.productHostToken) throw new WorkspaceHostError('Workspace management is unavailable', 'unavailable');
    const requestSignal = AbortSignal.any([this.workspaceLifetime.signal, AbortSignal.timeout(30_000), ...(signal ? [signal] : [])]);
    return this.workspaceExchange<T>(this.config.endpoint, this.config.productHostToken, request, requestSignal, this.workspaceLifetime.signal);
  }
  private async refreshRegistrations(signal?: AbortSignal) {
    const rows = this.config.productHostToken ? await this.requestWorkspace<ClientWorkspace[]>({ operation: 'list-workspaces' }, signal) : [];
    const order = new Map(this.preferences.map((row, index) => [row.id, index]));
    rows.sort((a, b) => (order.get(a.id) ?? Infinity) - (order.get(b.id) ?? Infinity));
    this.registrations = rows.map(row => {
      const preference = this.preferences[order.get(row.id) ?? -1];
      return registration(row, preference);
    });
    for (const [path, failure] of this.launchFailures) {
      if (failure.registeredPath && !rows.some(row => row.path === failure.registeredPath)) this.launchFailures.delete(path);
    }
  }
  private registered(id: string) {
    const row = this.registrations.find(row => row.id === id);
    if (!row) throw new WorkspaceHostError('Unknown Workspace registration', 'workspace_unavailable');
    return row;
  }
  private cwd(id: string) {
    const row = this.registered(id);
    if (row.removing) throw new WorkspaceHostError('Workspace removal is pending', 'workspace_unavailable');
    return row.path;
  }
  private activeRoots() { return this.registrations.filter(row => !row.removing).map(row => row.path); }
  private route(endpoint: string) {
    if (!sameEndpoint(endpoint, this.config.endpoint)) throw new Error('Workspace Host belongs to a different rustX process');
  }
  private readonly launchFailures = new Map<string, WorkspaceLaunchFailure>();
  async registerInitialWorkspaces() {
    let scope: WorkspaceCatalog | undefined;
    let selected = false;
    for (const path of this.config.initialWorkspaces ?? []) {
      try {
        scope ??= await this.listWorkspaces();
        const id = await this.registerClientWorkspace(scope, path);
        if (!selected) {
          await this.selectWorkspace(scope, id, { client: randomUUID(), sequence: 1 });
          selected = true;
        }
      } catch (error) {
        console.error(`rustx web: launcher Workspace ${path} unavailable (${String(error)})`);
        this.launchFailures.set(path, { path, kind: error instanceof WorkspaceHostError ? error.kind : undefined,
          registeredPath: error instanceof WorkspaceRegisteredElsewhere ? error.registeredPath : undefined });
      }
    }
  }
  async listWorkspaces(signal?: AbortSignal): Promise<WorkspaceCatalog> {
    await this.refreshRegistrations(signal);
    const preferredWorkspace = this.registrations.find(row => row.selected && !row.removing)?.id;
    return { authorityId: this.authorityId, endpoint: this.config.endpoint,
      workspaces: this.registrations.map(({ id, location, displayName, path, removing, templateEligible, managed }) => ({ id, location, displayName, displayPath: path, templateEligible, ...(managed ? { managed } : {}), ...(removing ? { removing } : {}) })),
      ...(this.launchFailures.size ? { launchFailures: [...this.launchFailures.values()] } : {}),
      ...(preferredWorkspace ? { preferredWorkspace } : {}),
      ...(this.stepPreview ? { nativeStepPreview: true as const } : {}),
      ...(this.config.productHostToken ? { workspaceManagement: true as const } : {}) };
  }
  private mutationScope(scope: WorkspaceAuthorityScope) {
    if (this.closed || scope.authorityId !== this.authorityId || !sameEndpoint(scope.endpoint, this.config.endpoint)) {
      throw new WorkspaceHostError('Workspace Host authority replaced', 'authority_replaced');
    }
  }
  close(): Promise<void> {
    this.closed = true;
    this.workspaceLifetime.abort();
    this.directories.close();
    for (const read of [...this.fileReads, ...this.documentReads, ...this.fileObservations, ...this.previewOwners.keys()]) read.abort();
    return this.closing ??= (async () => {
      const result = await Promise.allSettled([this.documents.dispose(), this.terminals.close(), this.terminalObserver?.then(close => close()), this.fileOwnership?.then(close => close()), ...this.fileObservationTasks, ...this.previewRetirements]);
      const failures = result.flatMap(item => item.status === 'rejected' ? [item.reason] : []);
      if (this.terminalFailure) failures.push(this.terminalFailure);
      if (failures.length) throw new AggregateError(failures, 'Host terminal settlement failed');
    })();
  }
  private async watchTerminals() {
    if (this.terminalFailure) throw this.terminalFailure;
    await (this.terminalObserver ??= this.observeTerminals(this.config.endpoint, this.config.transportToken!, (session, retiredThrough) => {
      if (this.closed || this.terminalObserverEnded) return;
      void this.terminals.retireOwnership(session, retiredThrough).catch(error => { this.terminalFailure = error; });
    }, () => {
      if (this.closed || this.terminalObserverEnded) return;
      this.terminalObserverEnded = true;
      this.terminalFailure ??= new Error('Native terminal ownership connection ended');
      void this.terminals.retireNative().catch(error => { this.terminalFailure = error; });
    }));
  }
  /** Only currently registered Workspaces authorize an initial or historical file read. */
  async readDelivery(scope: WorkspaceAuthorityScope, read: import('../shared/workspaces/host.ts').DeliveryRead, signal?: AbortSignal): Promise<import('../shared/workspaces/host.ts').DeliveryBytes> {
    return this.readFile(scope, read, FILE_PREVIEW_LIMITS.fileBytes, signal);
  }
  async openDeliveryPreview(scope: WorkspaceAuthorityScope, read: import('../shared/workspaces/host.ts').DeliveryRead, signal: AbortSignal): Promise<FilePreviewOperation> {
    this.mutationScope(scope); validateDeliveryRead(read);
    if (!this.config.productHostToken) throw new Error('Product Host native file mapping unavailable');
    return this.openPreviewOwner(scope, signal, async (active, acquire) => {
      const roots = this.activeRoots();
      if (!roots.length || roots.length > 32) throw new Error('Product Host file roots unavailable');
      return acquire(() => openNativeDeliveryPreview(this.config.endpoint, this.config.productHostToken!, read, roots, active));
    });
  }
  async openWorkspacePreview(scope: WorkspaceAuthorityScope, call: WorkbenchCall, signal: AbortSignal): Promise<FilePreviewOperation> {
    this.mutationScope(scope);
    if (call?.request?.kind !== 'preview' || typeof call.request.path !== 'string') throw new Error('Invalid workspace preview operation');
    const path = call.request.path;
    return this.openPreviewOwner(scope, signal, async (active, acquire, attachWorkspace) => {
      const root = await this.resolveWorkbenchRoot(scope, call.target, active);
      attachWorkspace(root.workspaceId);
      const check = async () => {
        const current = await this.resolveWorkbenchRoot(scope, call.target, active);
        if (current.cwd !== root.cwd) throw new WorkspaceHostError('source_changed', 'source_changed');
        if ('session_id' in call.target && 'ownershipGeneration' in root
          && (!('ownershipGeneration' in current) || current.ownershipGeneration !== root.ownershipGeneration))
          throw new WorkspaceHostError('authorization_revoked', 'authorization_revoked');
      };
      if (this.stepPreview && /\.(?:step|stp)$/i.test(path)) {
        const converter = this.stepPreview;
        return acquire(() => converter.open(root, path, check, active));
      }
      return acquire(() => {
        const operation = openWorkspaceBytePreview(root, path, active);
        return { ...operation,
          read: async (range, signal) => { await check(); const value = await operation.read(range, signal); await check(); return value; },
          close: async () => {
            try { if (!active.aborted) await check(); }
            catch (error) {
              try { await operation.close(); }
              catch (retirementError) { if (!(retirementError instanceof PreviewCancelled)) throw retirementError; }
              throw error;
            }
            await operation.close();
            if (!active.aborted) await check();
          },
        };
      });
    });
  }
  private async physicalPreview<T>(scope: WorkspaceAuthorityScope, signal: AbortSignal, work: () => Promise<T>): Promise<T> {
    this.mutationScope(scope); signal.throwIfAborted();
    if (this.fileReads.size >= 2) throw new WorkspaceHostError('File read capacity reached', 'capacity');
    const physical = new AbortController(); this.fileReads.add(physical);
    let settled = true;
    try {
      const value = await work(); this.mutationScope(scope); signal.throwIfAborted();
      return value;
    } catch (error) {
      if (error instanceof WorkspaceHostError && error.kind === 'file_settlement_unknown') settled = false;
      throw error;
    } finally { if (settled) this.fileReads.delete(physical); }
  }
  private async openPreviewOwner(scope: WorkspaceAuthorityScope, signal: AbortSignal,
    open: (signal: AbortSignal, acquire: (work: () => FilePreviewOperation | Promise<FilePreviewOperation>) => Promise<FilePreviewOperation>, attachWorkspace: (id: string) => void) => Promise<FilePreviewOperation>,
  ): Promise<FilePreviewOperation> {
    signal.throwIfAborted();
    if (this.previewOwners.size >= 2) throw new WorkspaceHostError('Preview owner capacity reached', 'capacity');
    const owner = new AbortController(); this.previewOwners.set(owner, undefined);
    const deadline = setTimeout(() => owner.abort(), 60_000); deadline.unref();
    let retire!: () => void, failRetirement!: (error: unknown) => void;
    const retirement = new Promise<void>((yes, no) => { retire = yes; failRetirement = no; }); void retirement.catch(() => {}); this.previewRetirements.add(retirement);
    let operation: FilePreviewOperation | undefined, closing: Promise<void> | undefined;
    const pending = new Set<Promise<import('../shared/file-preview.ts').FileBytes>>();
    const release = () => { clearTimeout(deadline); signal.removeEventListener('abort', abort); owner.signal.removeEventListener('abort', retired); this.previewOwners.delete(owner); this.previewRetirements.delete(retirement); retire(); };
    const close = () => closing ??= (async () => {
      await Promise.allSettled([...pending]);
      let settled = true;
      try {
        if (operation) {
          if (owner.signal.aborted) await operation.close();
          else {
            let validating = false;
            try { await this.physicalPreview(scope, owner.signal, () => { validating = true; return operation!.close(); }); }
            catch (error) {
              if (!validating) {
                owner.abort();
                try { await operation.close(); }
                catch (retirementError) { if (settlementFailureKind(retirementError)) throw retirementError; }
              }
              if (owner.signal.aborted && error === owner.signal.reason) throw new PreviewCancelled();
              throw error;
            }
          }
        }
      } catch (error) {
        if (error instanceof WorkspaceHostError && error.kind === 'file_settlement_unknown') { settled = false; clearTimeout(deadline); failRetirement(error); }
        throw error;
      } finally { if (settled) release(); }
    })();
    const retired = () => { if (operation) void close().catch(() => {}); };
    const abort = () => owner.abort(); signal.addEventListener('abort', abort, { once: true }); owner.signal.addEventListener('abort', retired, { once: true });
    try {
      const source = await open(owner.signal, work => this.physicalPreview(scope, owner.signal, async () => {
        const opened = await work();
        operation = opened;
        return opened;
      }), workspace => this.previewOwners.set(owner, workspace));
      owner.signal.throwIfAborted();
      return { version: source.version, bytes: source.bytes, file: source.file, nativeStep: source.nativeStep,
        read: (range, active = owner.signal) => {
          validateFileRead({ kind: 'bytes', range });
          if (closing || pending.size >= 2) return Promise.reject(new Error('Obsolete or full preview operation'));
          const cancel = () => owner.abort(active.reason);
          active.addEventListener('abort', cancel, { once: true }); if (active.aborted) cancel();
          const task = this.physicalPreview(scope, owner.signal, () => source.read(range, AbortSignal.any([owner.signal, active])));
          pending.add(task); void task.finally(() => { active.removeEventListener('abort', cancel); pending.delete(task); }).catch(() => {}); return task;
        }, close,
      };
    } catch (error) {
      if (operation) {
        owner.abort();
        try { await close(); }
        catch (retirementError) {
          if (retirementError instanceof WorkspaceHostError && retirementError.kind === 'file_settlement_unknown') throw retirementError;
        }
      } else if (error instanceof WorkspaceHostError && error.kind === 'file_settlement_unknown') { clearTimeout(deadline); failRetirement(error); }
      else release();
      throw error;
    }
  }
  async observeDelivery(scope: WorkspaceAuthorityScope, read: import('../shared/workspaces/host.ts').DeliveryRead, file: import('../../protocol/app-server/v101.ts').SessionFileReference, changed: () => void, signal: AbortSignal) {
    this.mutationScope(scope); validateDeliveryObservation(read, file);
    if (this.config.nativeFilesystem !== 'shared') throw new Error('Native filesystem observation unavailable on this Product Host');
    const probe = async (signal: AbortSignal) => {
      const value = await this.readFile(scope, { ...read, read: { kind: 'bytes', range: { offset: 0, length: 1 } } }, FILE_PREVIEW_LIMITS.fileBytes, signal);
      if (!sameSessionFile(value.file, file)) throw new Error('Delivery identity changed');
      return value.version;
    };
    return this.observeAuthorizedFile(scope, async signal => {
      if (!this.config.productHostToken) throw new Error('Product Host native file mapping unavailable');
      const roots = this.activeRoots();
      if (this.fileReads.size >= 2) throw new Error('Session file read capacity reached');
      const admission = new AbortController(); this.fileReads.add(admission);
      let authority: Awaited<ReturnType<typeof observeNativeDelivery>>, settled = true;
      try { authority = await observeNativeDelivery(this.config.endpoint, this.config.productHostToken, read, roots, changed, AbortSignal.any([signal, admission.signal])); }
      catch (error) { if (error instanceof WorkspaceHostError && error.kind === 'file_settlement_unknown') settled = false; throw error; }
      finally { if (settled) this.fileReads.delete(admission); }
      try {
        if (!sameSessionFile(authority.file, file)) throw new Error('Delivery identity changed');
        const root = this.activeRoots().find(path => {
          const stat = statSync(path, { bigint: true }); return String(stat.dev) === file.scope.device && String(stat.ino) === file.scope.inode;
        });
        if (!root) throw new Error('Authorized observation root unavailable');
        return { path: join(root, file.path), authority };
      } catch (error) { await authority.close(); throw error; }
    }, probe, undefined, changed, signal);
  }
  observeWorkspaceFile(scope: WorkspaceAuthorityScope, call: WorkbenchCall, changed: () => void, signal: AbortSignal) {
    if (call?.request?.kind !== 'preview') throw new Error('Invalid workspace file observation');
    const path = call.request.path;
    const probe = (signal: AbortSignal) => this.workbench(scope, { target: call.target, request: { kind: 'preview', path, read: { kind: 'bytes', range: { offset: 0, length: 1 } } } }, signal);
    return this.observeAuthorizedFile(scope, async signal => {
      const value = await probe(signal);
      if (!value.cwd || !value.preview) throw new Error('Workspace file observation unavailable');
      return { path: join(value.cwd, path) };
    }, async signal => {
      const value = await probe(signal);
      if (!value.preview) throw new Error('Workspace file observation unavailable');
      return value.preview.version;
    }, 'session_id' in call.target ? call.target.session_id : undefined, changed, signal);
  }
  private async observeAuthorizedFile(scope: WorkspaceAuthorityScope, locate: (signal: AbortSignal) => Promise<{ path: string; authority?: import('../shared/file-observation.ts').PreviewObservation }>, probe: (signal: AbortSignal) => Promise<string>, nativeOwnership: string | undefined, changed: () => void, signal: AbortSignal) {
    this.mutationScope(scope); signal.throwIfAborted();
    if (nativeOwnership && this.fileOwnershipLost) throw new Error('Native file ownership observation unavailable');
    if (this.fileObservations.size >= 32) throw new WorkspaceHostError('File observation capacity reached', 'capacity');
    const operation = new AbortController(); this.fileObservations.add(operation);
    let finish!: () => void;
    const retired = new Promise<void>(resolve => { finish = resolve; }); this.fileObservationTasks.add(retired);
    const abort = () => operation.abort(); signal.addEventListener('abort', abort, { once: true });
    const release = () => { signal.removeEventListener('abort', abort); this.fileObservations.delete(operation); this.fileHints.delete(operation); this.fileObservationTasks.delete(retired); finish(); };
    let native: import('../shared/file-observation.ts').PreviewObservation | undefined;
    try {
      if (nativeOwnership) this.fileHints.set(operation, { session: nativeOwnership, changed });
      if (nativeOwnership) await (this.fileOwnership ??= this.observeTerminals(this.config.endpoint, this.config.transportToken!, session => {
        for (const hint of this.fileHints.values()) if (hint.session === session) hint.changed();
      }, () => {
        this.fileOwnershipLost = true;
        for (const observer of this.fileHints.keys()) observer.abort();
      }));
      if (nativeOwnership && this.fileOwnershipLost) throw new Error('Native file ownership observation unavailable');
      const target = await locate(operation.signal); native = target.authority;
      void native?.done.then(() => { changed(); operation.abort(); }); operation.signal.throwIfAborted();
      const observation = await observeFile(target.path, () => probe(operation.signal), changed, operation.signal);
      void observation.done.then(() => native?.close());
      const done = Promise.all([observation.done, native?.done]).then(() => { release(); });
      return { version: observation.version, done, close: async () => { operation.abort(); await Promise.all([observation.close(), native?.close()]); await done; } };
    } catch (error) { await native?.close(); release(); throw error; }
  }
  private async readFile(scope: WorkspaceAuthorityScope, read: import('../shared/workspaces/host.ts').DeliveryRead, maxBytes: number, signal?: AbortSignal): Promise<import('../shared/workspaces/host.ts').DeliveryBytes> {
    this.mutationScope(scope);
    validateDeliveryRead(read);
    if (!this.config.productHostToken) throw new Error('Product Host native file mapping unavailable');
    if (this.fileReads.size >= 2) throw new Error('Session file read capacity reached');
    const operation = new AbortController();
    this.fileReads.add(operation);
    let settled = true;
    const abort = () => operation.abort();
    signal?.addEventListener('abort', abort, { once: true });
    try {
      signal?.throwIfAborted();
      const roots = this.activeRoots();
      if (!roots.length || roots.length > 32) throw new Error('Product Host file roots unavailable');
      const bytes = await readNativeDelivery(this.config.endpoint, this.config.productHostToken, read, roots, operation.signal, maxBytes);
      this.mutationScope(scope);
      operation.signal.throwIfAborted();
      return bytes;
    } catch (cause) {
      if (cause instanceof WorkspaceHostError && cause.kind === 'file_settlement_unknown') settled = false;
      throw cause;
    } finally { signal?.removeEventListener('abort', abort); if (settled) this.fileReads.delete(operation); }
  }
  async previewDocument(scope: WorkspaceAuthorityScope, request: DocumentRequest, signal?: AbortSignal): Promise<DocumentResult> {
    this.mutationScope(scope);
    if (!request || !['docx', 'pptx'].includes(request.extension)
      || Object.keys(request).some(key => !['target', 'source', 'extension'].includes(key))
      || !request.target || typeof request.target.session_id !== 'string' || typeof request.target.attachment_id !== 'string'
      || !request.source || !['session_file', 'artifact'].includes(request.source.kind)) throw new Error('Invalid document coordinates');
    const source = request.source;
    if (source.agent_id !== undefined && (typeof source.agent_id !== 'string' || !source.agent_id || source.agent_id.length > 256)) throw new Error('Invalid Agent coordinates');
    if (source.kind === 'artifact') {
      if (typeof source.artifact_id !== 'string' || source.artifact_id.length > 256
        || Object.keys(source).some(key => !['kind', 'artifact_id', 'agent_id'].includes(key))) throw new Error('Invalid document coordinates');
    } else if (!validDeliveryLocator(source.locator) || !Number.isSafeInteger(source.delivery_index)
      || source.delivery_index < 0
      || Object.keys(source).some(key => !['kind', 'locator', 'delivery_index', 'agent_id'].includes(key))) throw new Error('Invalid document coordinates');
    if (!this.config.productHostToken) throw new Error('preview_unavailable');
    if (this.documentReads.size) throw new Error('capacity');
    const operation = new AbortController(); this.documentReads.add(operation);
    let settled = true;
    const abort = () => operation.abort(); signal?.addEventListener('abort', abort, { once: true });
    try {
      signal?.throwIfAborted();
      return await this.documents.deriveDocument(request, async () => {
        this.mutationScope(scope); operation.signal.throwIfAborted();
        if (source.kind === 'session_file') return this.readFile(scope, { target: request.target, locator: source.locator, delivery_index: source.delivery_index, agent_id: source.agent_id }, FILE_PREVIEW_LIMITS.officeBytes, operation.signal);
        const result = await readNativeSource(this.config.endpoint, this.config.productHostToken!, request.target, source, [], operation.signal, { kind: 'bytes' }, FILE_PREVIEW_LIMITS.officeBytes);
        this.mutationScope(scope); operation.signal.throwIfAborted(); return result;
      }, operation.signal);
    } catch (cause) {
      if (cause instanceof OfficeSettlementError) {
        settled = false;
        throw new WorkspaceHostError('converter_unavailable', 'converter_settlement_unknown');
      }
      if (cause instanceof WorkspaceHostError && cause.kind === 'file_settlement_unknown') {
        settled = false;
        throw cause;
      }
      if (cause instanceof NativeFileReadError && cause.error.data?.kind === 'session_file_read') {
        const reason = cause.error.data.reason;
        throw new Error(({ missing: 'source_missing', unauthorized: 'authorization_revoked', unavailable: 'source_unavailable',
          not_regular: 'source_unavailable', replaced: 'source_changed', too_large: 'too_large', capacity: 'capacity', read_failed: 'failure' } as const)[reason]);
      }
      throw cause;
    } finally { signal?.removeEventListener('abort', abort); if (settled) this.documentReads.delete(operation); }
  }
  async workbench(scope: WorkspaceAuthorityScope, call: WorkbenchCall, signal?: AbortSignal): Promise<WorkbenchResult> {
    if (call?.request?.kind !== 'office') return this.runWorkbench(scope, call, signal);
    this.mutationScope(scope); signal?.throwIfAborted();
    if (this.documentReads.size) throw new Error('capacity');
    const operation = new AbortController(); this.documentReads.add(operation);
    const abort = () => operation.abort(); signal?.addEventListener('abort', abort, { once: true });
    let settled = true;
    try { return await this.runWorkbench(scope, call, operation.signal); }
    catch (error) {
      if (error instanceof OfficeSettlementError) { settled = false; throw new WorkspaceHostError('converter_unavailable', 'converter_settlement_unknown'); }
      throw error;
    } finally { signal?.removeEventListener('abort', abort); if (settled) this.documentReads.delete(operation); }
  }
  private async workspacePreview(scope: WorkspaceAuthorityScope, root: WorkspaceRoot, path: string, options: import('../shared/file-preview.ts').FileReadOptions, signal: AbortSignal, max = FILE_PREVIEW_LIMITS.fileBytes) {
    this.mutationScope(scope); signal.throwIfAborted();
    if (this.fileReads.size >= 2) throw new WorkspaceHostError('File read capacity reached', 'capacity');
    const operation = new AbortController(); this.fileReads.add(operation);
    const abort = () => operation.abort(); signal.addEventListener('abort', abort, { once: true });
    try { return await readWorkspacePreview(root, path, options, operation.signal, max); }
    finally { signal.removeEventListener('abort', abort); this.fileReads.delete(operation); }
  }
  private workbenchRoot(workspaceId: string) {
    const root = { cwd: this.cwd(workspaceId), workspaceId, identity: this.registered(workspaceId).identity };
    withWorkspacePath(root, '', true, () => {});
    return root;
  }
  private async resolveWorkbenchRoot(scope: WorkspaceAuthorityScope, target: WorkbenchCall['target'], signal?: AbortSignal) {
    this.mutationScope(scope); signal?.throwIfAborted();
    if (!target || typeof target !== 'object' || Array.isArray(target)) throw new Error('Invalid workbench target');
    const keys = 'workspace_id' in target ? ['workspace_id'] : ['session_id', 'active_node'];
    if (Object.keys(target).length !== keys.length || !Object.entries(target).every(([key, value]) => keys.includes(key) && typeof value === 'string' && /^[a-zA-Z0-9_-]{1,128}$/.test(value))) throw new Error('Invalid workbench target');
    if (this.config.nativeFilesystem !== 'shared') throw new Error('Native filesystem mapping unavailable on this Product Host');
    if ('workspace_id' in target) return this.workbenchRoot(target.workspace_id);
    if (!this.config.transportToken) throw new Error('Native filesystem mapping unavailable on this Product Host');
    const native = await this.readSession(this.config.endpoint, this.config.transportToken, target);
    this.mutationScope(scope); signal?.throwIfAborted();
    const location = this.classifyLocation(native.cwd);
    if (!location.authorized || !location.workspaceId) throw new WorkspaceHostError('Workspace is not authorized', 'authorization_revoked');
    return { ...native, ...this.workbenchRoot(location.workspaceId) };
  }
  private async runWorkbench(scope: WorkspaceAuthorityScope, call: WorkbenchCall, signal?: AbortSignal): Promise<WorkbenchResult> {
    this.mutationScope(scope);
    const target = call?.target;
    if (!target || typeof target !== 'object' || Array.isArray(target) || !call.request) throw new Error('Invalid workbench target');
    const keys = 'workspace_id' in target ? ['workspace_id'] : ['session_id', 'active_node'];
    if (Object.keys(target).length !== keys.length || !Object.entries(target).every(([key, value]) => keys.includes(key) && typeof value === 'string' && /^[a-zA-Z0-9_-]{1,128}$/.test(value))) throw new Error('Invalid workbench target');
    if ('session_id' in target && (this.config.nativeFilesystem !== 'shared' || !this.config.transportToken)) throw new WorkspaceHostError('Native filesystem mapping unavailable on this Product Host', 'mapping_unavailable');
    const read = () => this.resolveWorkbenchRoot(scope, target, signal);
    const check = (cwd: string) => {
      this.mutationScope(scope); signal?.throwIfAborted();
      if ('workspace_id' in target && this.cwd(this.registered(target.workspace_id).location) !== cwd) throw new Error('Workspace authority changed');
    };
    const request = call.request;
    if (request.kind === 'create' || request.kind === 'input' || request.kind === 'resize' || request.kind === 'poll' || request.kind === 'terminals' || request.kind === 'close') {
      if ('session_id' in target && request.kind !== 'close') await this.watchTerminals();
      this.mutationScope(scope);
      if ('session_id' in target && this.terminalFailure) throw this.terminalFailure;
      const value = await this.terminals.request(target, read, request, signal);
      this.mutationScope(scope); signal?.throwIfAborted();
      return value;
    }
    const authorized = await read();
    const root = authorized.cwd;
    check(root);
    if (request.kind === 'resolve') {
      const input = request.path;
      if (typeof input !== 'string' || !input || input.length > 4096 || /[\u0000-\u001f\u007f]/.test(input)) throw new Error('Invalid file reference');
      const path = relative(root, resolve(root, input));
      if (!path || path === '..' || path.startsWith('../') || isAbsolute(path)) throw new WorkspaceHostError('File reference is outside this workspace', 'outside_workspace');
      const fd = openPreviewPath(authorized, path);
      try {
        if (!fstatSync(fd).isFile()) throw new WorkspaceHostError('Not a regular file', 'source_unavailable');
        return { path };
      } finally { closeSync(fd); }
    }
    if (request.kind === 'office') {
      const path = request.path, extension = path.split('.').at(-1)?.toLowerCase();
      if (extension !== 'docx' && extension !== 'pptx') throw new Error('converter_unavailable');
      const result = await this.documents.deriveWorkspaceOffice(extension, async mode => {
        this.mutationScope(scope); signal?.throwIfAborted();
        const { cwd: current } = await read();
        check(current);
        if (current !== root) throw new Error('source_changed');
        const range = mode === 'probe' ? { offset: 0, length: 1 } : undefined;
        return this.workspacePreview(scope, authorized, path, { kind: 'bytes', range }, signal ?? new AbortController().signal, FILE_PREVIEW_LIMITS.officeBytes);
      }, signal ?? new AbortController().signal);
      check(root);
      if (result.preview.kind !== 'pdf') throw new Error('converter_failure');
      return { cwd: root, preview: { data: result.preview.data, version: result.digest, offset: 0, bytes: result.preview.data.byteLength, eof: true } };
    }
    if (request.kind === 'preview') {
      const preview = await this.workspacePreview(scope, authorized, request.path, request.read, signal ?? new AbortController().signal);
      const { cwd: current } = await read(); check(current);
      if (current !== root) throw new Error('source_changed');
      return { cwd: root, preview };
    }
    if (request.kind === 'applications') return { applications: this.desktop.catalog(true) };
    if (request.kind === 'open') {
      if (!['files', 'code'].includes(request.application) || typeof request.directory !== 'boolean') throw new Error('Invalid workspace application');
      if (this.desktopPending) throw new Error('A desktop launch is already pending');
      this.desktopPending = true;
      try {
        const launch = this.desktop.prepare(request.application);
        withWorkspacePath(authorized, request.path, request.directory, fd => {
          if (!request.directory && !fstatSync(fd).isFile()) throw new Error('Not a regular file');
        });
        await launch(root, join(root, request.path), !request.directory);
        return {};
      } finally { this.desktopPending = false; }
    }
    if (request.kind === 'files') return this.directories.page(authorized, target, request);
    throw new Error('Invalid workbench request');
  }
  async desktopCatalog(scope: WorkspaceAuthorityScope, refresh = false): Promise<DesktopCatalog> {
    this.mutationScope(scope);
    if (this.config.nativeFilesystem !== 'shared' || !this.config.transportToken) return { available: false, reason: 'mapping' };
    return this.desktop.catalog(refresh);
  }
  private desktopPending = false;
  async openWorkspace(scope: WorkspaceAuthorityScope, target: DesktopTarget, application: DesktopAppId) {
    this.mutationScope(scope);
    if (!target || typeof target !== 'object' || Array.isArray(target) || Object.keys(target).length !== 2
      || !['session_id', 'active_node'].every(key => typeof target[key as keyof DesktopTarget] === 'string' && /^[a-zA-Z0-9_-]{1,128}$/.test(target[key as keyof DesktopTarget]))
      || !['files', 'terminal', 'code'].includes(application)) throw new Error('Invalid desktop target or application');
    if (this.config.nativeFilesystem !== 'shared' || !this.config.transportToken) throw new Error('Native filesystem mapping unavailable on this Product Host');
    if (this.desktopPending) throw new Error('A desktop launch is already pending');
    this.desktopPending = true;
    try {
      const launch = this.desktop.prepare(application);
      const { cwd } = await this.readSession(this.config.endpoint, this.config.transportToken, target);
      this.mutationScope(scope);
      const location = this.classifyLocation(cwd);
      if (!location.authorized) throw new Error(`Workspace directory is ${location.reason}; it cannot be opened`);
      try { withWorkspacePath(cwd, '', true, () => {}); }
      catch (cause) { throw new Error('Workspace directory is unavailable', { cause }); }
      return await launch(cwd);
    } finally { this.desktopPending = false; }
  }
  async workspaceBrowseInfo(scope: WorkspaceAuthorityScope, signal?: AbortSignal) {
    this.mutationScope(scope);
    return this.requestWorkspace<ClientBrowseInfo>({ operation: 'browse-info' }, signal);
  }
  async listClientDirectory(scope: WorkspaceAuthorityScope, path: string, filter?: string, signal?: AbortSignal, cursor?: string) {
    this.mutationScope(scope);
    return this.requestWorkspace<ClientDirectory>({ operation: 'list-directory', path, filter, cursor }, signal);
  }
  async createClientDirectory(scope: WorkspaceAuthorityScope, parent: string, name: string, signal?: AbortSignal) {
    this.mutationScope(scope);
    return this.requestWorkspace<string>({ operation: 'create-directory', parent, name }, signal);
  }
  async registerClientWorkspace(scope: WorkspaceAuthorityScope, path: string, displayName?: string, signal?: AbortSignal) {
    this.mutationScope(scope);
    const row = await this.requestWorkspace<ClientWorkspace>({ operation: 'register', path, display_name: displayName }, signal);
    this.launchFailures.delete(path);
    return this.remember(row);
  }
  private remember(row: ClientWorkspace) {
    if (!this.registrations.some(existing => existing.id === row.id)) this.registrations.push(registration(row));
    return row.id;
  }
  private get workspaceCaller() {
    return createHash('sha256').update(resolve(this.config.metadataFile)).digest('hex');
  }
  async inspectTemplate(scope: WorkspaceAuthorityScope, id: string, signal?: AbortSignal) {
    this.mutationScope(scope);
    this.cwd(id);
    return this.requestWorkspace<{ files: string[]; revision: string }>({ operation: 'inspect-template', workspace_id: id }, signal);
  }
  async setTemplateEligibility(scope: WorkspaceAuthorityScope, id: string, eligible: boolean, revision?: string) {
    await this.lane(id, async () => {
      this.mutationScope(scope);
      this.cwd(id);
      await this.requestWorkspace<null>({ operation: 'set-template-eligibility', workspace_id: id, eligible, revision });
    });
  }
  async createManagedWorkspace(scope: WorkspaceAuthorityScope, input: ManagedWorkspaceRequest, signal?: AbortSignal) {
    this.mutationScope(scope);
    const row = await this.requestWorkspace<ClientWorkspace>({
      operation: 'create-managed-workspace', caller: this.workspaceCaller, operation_id: input.operationId,
      display_name: input.displayName, source_workspace_id: input.sourceId, revision: input.revision,
    }, signal);
    return this.remember(row);
  }
  async lookupManagedWorkspace(scope: WorkspaceAuthorityScope, operationId: string, signal?: AbortSignal) {
    this.mutationScope(scope);
    return this.requestWorkspace<ManagedWorkspaceLookup>({
      operation: 'lookup-managed-workspace', caller: this.workspaceCaller, operation_id: operationId,
    }, signal);
  }
  async renameWorkspace(scope: WorkspaceAuthorityScope, id: string, displayName: string) {
    this.mutationScope(scope);
    this.registered(id);
    if (!displayName.trim() || displayName.length > 120) throw new Error('Workspace name must contain 1–120 characters');
    this.commit(this.registrations.map(row => row.id === id ? { ...row, displayName: displayName.trim() } : row));
  }
  async reorderWorkspace(scope: WorkspaceAuthorityScope, id: string, before?: string) {
    this.mutationScope(scope);
    const row = this.registered(id);
    if (before === id) return;
    if (before) this.registered(before);
    const rows = this.registrations.filter(row => row.id !== id);
    rows.splice(before ? rows.findIndex(row => row.id === before) : rows.length, 0, row);
    this.commit(rows);
  }
  async selectWorkspace(scope: WorkspaceAuthorityScope, id: string, intent: import('../shared/workspaces/host.ts').WorkspaceSelectionIntent) {
    this.mutationScope(scope); this.registered(id);
    if (!intent || typeof intent.client !== 'string' || !/^[a-f0-9-]{36}$/.test(intent.client)
      || !Number.isSafeInteger(intent.sequence) || intent.sequence < 1) throw new Error('Invalid Workspace selection');
    if (intent.sequence <= (this.selections.get(intent.client) ?? 0)) return;
    this.commit(this.registrations.map(({ selected: _selected, ...row }) => row.id === id ? { ...row, selected: true } : row));
    this.selections.delete(intent.client); this.selections.set(intent.client, intent.sequence);
    while (this.selections.size > 32) this.selections.delete(this.selections.keys().next().value!);
  }
  /** Per-registration authority lane. A native configuration mutation holds its
   * registration's lane from first resolution to final reread, so removal can
   * never commit while that registration still has a native write in flight.
   * Preference updates commit synchronously between awaits. */
  private lanes = new Map<string, Promise<unknown>>();
  private lane<T>(id: string, operation: () => Promise<T>): Promise<T> {
    const previous = this.lanes.get(id) ?? Promise.resolve();
    const work = previous.catch(() => {}).then(operation);
    this.lanes.set(id, work);
    return work.finally(() => { if (this.lanes.get(id) === work) this.lanes.delete(id); });
  }
  removeWorkspace(scope: WorkspaceAuthorityScope, id: string) {
    return this.retireWorkspace(scope, id, 'remove');
  }
  deleteManagedWorkspace(scope: WorkspaceAuthorityScope, id: string) {
    return this.retireWorkspace(scope, id, 'delete-managed-workspace');
  }
  private retireWorkspace(scope: WorkspaceAuthorityScope, id: string, operation: 'remove' | 'delete-managed-workspace') {
    return this.lane(id, async () => {
      this.mutationScope(scope); this.registered(id);
      try {
        await this.requestWorkspace<null>({ operation, workspace_id: id });
      } catch (error) {
        if (!(error instanceof WorkspaceHostError && error.uncertain)) throw error;
        try { await this.refreshRegistrations(); } catch { throw error; }
        if (this.registrations.some(row => row.id === id)) throw error;
      }
      this.mutationScope(scope);
      this.commit(this.registrations.filter(row => row.id !== id));
      for (const [owner, workspace] of this.previewOwners) {
        if (workspace === id) owner.abort();
      }
      this.directories.close(id);
      await this.terminals.retireWorkspace(id);
    });
  }
  async resolveWorkspace(id: string, endpoint: string) {
    this.route(endpoint);
    await this.refreshRegistrations();
    return { cwd: this.cwd(id) };
  }
  /** One native App Server connection in one registration's authority lane.
   * The registration is resolved before connecting and again immediately
   * before submission; `current` re-resolves it after native work. */
  private nativeLane<T>(id: string, resolve: () => Promise<string>, run: (client: AppServerClient, cwd: string, current: () => Promise<boolean>) => Promise<T>, native?: string): Promise<T> {
    return this.lane(id, () => this.nativeConnection(resolve, run, native));
  }
  /** Read-only native work owns its connection and frozen target, without
   * holding the Workspace mutation lane during external source preparation. */
  private async nativeConnection<T>(resolve: () => Promise<string>, run: (client: AppServerClient, cwd: string, current: () => Promise<boolean>) => Promise<T>, native?: string, signal?: AbortSignal): Promise<T> {
    signal?.throwIfAborted();
    const cwd = await resolve();
    if (!this.config.transportToken) throw new Error('Workspace Host has no native configuration connection');
    signal?.throwIfAborted();
    const transport = await WebSocketTransport.connect({ endpoint: this.config.endpoint, token: this.config.transportToken });
    const abort = () => { void transport.close(); };
    signal?.addEventListener('abort', abort, { once: true });
    try {
      signal?.throwIfAborted();
      const client = await AppServerClient.initialize({ transport, identity: { name: 'rustx-product-host', version: '0.1.0' } });
      if (native !== undefined && client.authorityId !== native) throw new WorkspaceHostError('App Server authority replaced', 'native_replaced');
      if (await resolve() !== cwd) throw new Error('Workspace authority changed');
      signal?.throwIfAborted();
      return await run(client, cwd, async () => await resolve() === cwd);
    } finally { signal?.removeEventListener('abort', abort); await transport.close(); }
  }
  async configureWorkspacePlugins(id: string, endpoint: string, plugin: WorkspacePluginOperation): Promise<WorkspacePluginResult> {
    if (typeof plugin.native !== 'string' || !plugin.native || typeof plugin.scope?.endpoint !== 'string'
      || !sameEndpoint(plugin.scope.endpoint, endpoint)) throw new WorkspaceHostError('Invalid Workspace configuration authority');
    if ((plugin.execution_session !== undefined && (!plugin.expected_directory || typeof plugin.execution_session !== 'string' || !plugin.execution_session))
      || (plugin.kind !== 'plugin_list' && !plugin.expected_directory)) {
      throw new WorkspaceHostError('Missing Workspace directory or Execution Session');
    }
    return this.nativeLane(id, () => {
      this.mutationScope(plugin.scope);
      return this.resolveExpectedDirectory(id, endpoint, plugin.expected_directory);
    }, async (client, cwd, current) => {
      const target = { kind: 'workspace' as const, directory: cwd };
      const execution_session = plugin.execution_session;
      const listTarget = { ...target, execution_session };
      switch (plugin.kind) {
        case 'plugin_list': {
          const { page } = await client.call('plugin/list', { ...plugin.query, target: listTarget }, 'plugins');
          if (!await current()) throw new WorkspaceHostError('Workspace authority changed', 'workspace_unavailable');
          return { kind: 'plugin_list', page };
        }
        case 'plugin_refresh': {
          const { result } = await client.call('plugin/refresh', { ...plugin.refresh, target: listTarget }, 'plugin_refreshed');
          return { kind: 'plugin_refresh', result };
        }
        case 'plugin_write': {
          const { mutation, expected_revision } = plugin;
          if (mutation?.kind === 'plugin_directory') {
            const source = mutation.operation?.kind === 'import' ? mutation.operation.source : undefined;
            if (source?.kind === 'client' && (!execution_session || source.workspace !== cwd || source.execution_session !== execution_session)) {
              throw new WorkspaceHostError('Import source is outside the admitted Workspace', 'workspace_unavailable');
            }
          } else {
            const config = mutation?.kind === 'config' ? mutation.mutation : undefined;
            const pluginPolicy = config?.unit === 'source_tools' && typeof config.id === 'string' && config.id.startsWith('plugin:');
            if (!config || (!pluginPolicy && !['plugin_package', 'plugin_skill_selected', 'plugin_mcp_policy'].includes(config.unit))) {
              throw new WorkspaceHostError('Expected a Plugin mutation');
            }
          }
          const { revision, diagnostics } = await client.call('configuration/sourceWrite', { target, execution_session, expected_revision, mutation }, 'sources_written');
          return { kind: 'plugin_write', revision, diagnostics };
        }

      }
      throw new WorkspaceHostError('Unknown Plugin operation');
    }, plugin.native);
  }

  private readSettings(id: string, approvalRevision?: string) {
    return this.requestWorkspace<import('../../protocol/app-server/v101.ts').SourceSettings>({
      operation: 'read-settings', workspace_id: id, ...(approvalRevision && { approval_revision: approvalRevision }),
    });
  }

  readonly settingsUpload: SettingsUpload = {
    begin: ({ id, endpoint, expected_directory, expected_revision, byte_length, sha256 }) => this.lane(id, async () => {
      const directory = await this.resolveExpectedDirectory(id, endpoint, expected_directory);
      const { upload_id } = await this.requestWorkspace<{ upload_id: string }>({
        operation: 'begin-settings', workspace_id: id, expected_revision, byte_length, sha256,
      });
      return { upload_id, directory };
    }),
    write: ({ upload_id, offset, data }) => this.requestWorkspace<void>({ operation: 'write-settings-chunk', upload_id, offset, data }),
    abort: ({ upload_id }) => this.requestWorkspace<void>({ operation: 'abort-settings', upload_id }),
    commit: ({ id, endpoint, expected_directory, upload_id }) => this.lane(id, async () => {
      const cwd = await this.resolveExpectedDirectory(id, endpoint, expected_directory);
      const target = { kind: 'workspace' as const, directory: cwd };
      const acknowledgement = await this.requestWorkspace<{ revision: string; approval?: boolean }>({
        operation: 'commit-settings', workspace_id: id, upload_id, resource_transfer: false,
      });
      let reread: WorkspaceConfigurationReread;
      try {
        const projection = await this.readSettings(id, acknowledgement.approval ? acknowledgement.revision : undefined);
        reread = await this.resolveExpectedDirectory(id, endpoint, cwd) === cwd
          ? { status: 'observed', projection }
          : { status: 'failed', error: 'Workspace authority changed during the authoritative reread' };
      } catch (error) { reread = { status: 'failed', error: error instanceof Error ? error.message : String(error) }; }
      return { acknowledgement: { target, revision: acknowledgement.revision }, reread };
    }),
  };

  async configureWorkspace(id: string, endpoint: string, operation: WorkspaceConfigurationOperation): Promise<WorkspaceConfigurationResult> {
    if (operation.kind === 'write') {
      return { kind: 'write', commit: await writeWorkspaceSettings(this.settingsUpload, id, endpoint, operation) };
    }
    if (operation.kind === 'read') return this.lane(id, async () => {
      await this.resolveExpectedDirectory(id, endpoint, operation.expected_directory);
      return { kind: 'read', projection: await this.readSettings(id) };
    });
    const transfer = operation.kind === 'transfer' ? operation : undefined;
    if (transfer && (typeof transfer.native !== 'string' || !transfer.native || !transfer.expected_directory
      || typeof transfer.scope?.endpoint !== 'string' || !sameEndpoint(transfer.scope.endpoint, endpoint)
      || transfer.mutation?.kind !== 'resource_transfer')) {
      throw new WorkspaceHostError('Invalid resource transfer');
    }
    return this.nativeLane(id, () => {
      if (transfer) this.mutationScope(transfer.scope);
      return this.resolveExpectedDirectory(id, endpoint, operation.expected_directory);
    }, async (client, cwd, current) => {
      const target = { kind: 'workspace' as const, directory: cwd };
      if (operation.kind === 'transfer') {
        await client.call('configuration/sourceWrite', { target, expected_revision: operation.expected_revision, mutation: operation.mutation }, 'sources_written');
        return { kind: 'transfer' };
      }
      if (operation.kind === 'model_probe') {
        const { outcome } = await client.call('model/probe', { target, model: operation.model, source: operation.source }, 'model_probe').catch(error => {
          if (error instanceof AppServerRequestError && error.error.code === -32601) {
            throw new WorkspaceHostError('App Server does not support model connection tests', 'model_probe_unsupported');
          }
          throw error;
        });
        if (!await current()) throw new Error('Workspace authority changed');
        return { kind: 'model_probe', outcome };
      }
      if (operation.kind === 'mcp_probe') {
        const { result } = await client.call('mcp/probe', { target, id: operation.id, expected_revision: operation.expected_revision }, 'mcp_probe');
        if (!await current()) throw new Error('Workspace authority changed');
        return { kind: 'mcp_probe', result };
      }
      if (operation.kind === 'reconcile') await client.call('configuration/reconcile', { target }, 'configuration_receipt');
      else throw new Error('Unknown configuration operation');
      const projection = await this.readSettings(id);
      if (!await current()) throw new Error('Workspace authority changed');
      return { kind: operation.kind, projection };
    }, transfer?.native);
  }

  private async resolveExpectedDirectory(id: string, endpoint: string, expected?: string) {
    const { cwd } = await this.resolveWorkspace(id, endpoint);
    if (expected !== undefined && expected !== cwd) throw new WorkspaceHostError('Workspace directory changed', 'workspace_unavailable');
    return cwd;
  }
  /** Native Workflow file authoring in exactly this registered Workspace of
   * exactly the Product Host authority that admitted the transaction. A
   * replaced authority is `authority_replaced` even when it reuses the
   * registration ID; a registration that is unknown, unavailable or changed
   * is `workspace_unavailable`. Neither falls back to another directory. */
  async workflowWorkspace(scope: WorkspaceAuthorityScope, native: string, id: string, operation: WorkflowHostOperation, signal?: AbortSignal): Promise<WorkflowHostResult> {
    validateWorkflowOperation(operation);
    if (typeof native !== 'string' || !native) throw new WorkspaceHostError('Expected native App Server authority', 'native_replaced');
    const resolve = async () => {
      this.mutationScope(scope);
      try { return await this.resolveExpectedDirectory(id, scope.endpoint, operation.kind === 'tool_catalog' || operation.kind === 'enable' ? operation.expected_directory : undefined); }
      catch (cause) { throw new WorkspaceHostError(cause instanceof Error ? cause.message : String(cause), 'workspace_unavailable'); }
    };
    const run = async (client: AppServerClient, cwd: string, current: () => Promise<boolean>): Promise<WorkflowHostResult> => {
      const target = { kind: 'workspace' as const, directory: cwd };
      const unchanged = async () => {
        if (!await current()) throw new WorkspaceHostError('Workspace authority changed', 'workspace_unavailable');
      };
      const request: WorkflowRequest = (operation, expected) => client.call(operation.method, operation.params, expected);
      switch (operation.kind) {
        case 'list': {
          const { library } = await client.call('workflow/list', { target }, 'workflow_library');
          await unchanged();
          return { kind: 'list', library };
        }
        case 'read': {
          const source = await readWorkflowSource(client, request, target, operation.id);
          await unchanged();
          return { kind: 'read', source };
        }
        case 'model_choices': {
          const { choices } = await client.call('workflow/modelChoices', { target, query: operation.query, expected_revision: operation.expected_revision }, 'workflow_model_choices');
          await unchanged();
          return { kind: 'model_choices', choices };
        }
        case 'enable': {
          const { revision } = await client.call('configuration/sourceWrite', { target, expected_revision: operation.expected_revision,
            mutation: { kind: 'config', mutation: { unit: 'workflow_enabled', id: operation.id, enabled: operation.enabled } } }, 'sources_written');
          return { kind: 'enable', revision };
        }
        case 'tool_catalog': {
          const execution_session = operation.execution_session?.cwd === cwd ? operation.execution_session.id : undefined;
          const { source, cursor, expected_scope, refresh } = operation;
          const { catalog } = await client.call('tools/catalog', { target, source, cursor, expected_scope, refresh, execution_session }, 'workflow_tool_catalog');
          await unchanged();
          return { kind: 'tool_catalog', catalog };
        }
        case 'analyze': {
          const { report } = await withWorkflowDocument(client, request, target, operation.document, reference => client.call('workflow/analyze', { target, id: operation.id, document: reference, generation: operation.generation, query: operation.query }, 'workflow_analysis'));
          await unchanged();
          if (!analysisMatches(report, target, operation.id, operation.generation, operation.query)) throw new Error('Mismatched Workflow analysis target or query');
          return { kind: 'analyze', report };
        }
        case 'check': {
          const report = await checkWorkflowDocument(client, request, target, operation.id, operation.document);
          await unchanged();
          return { kind: 'check', report };
        }
        case 'write': {
          const commit = (edit: import('../../protocol/app-server/v101.ts').WorkflowEdit) => client.call('configuration/sourceWrite', { target, expected_revision: operation.expected_revision, mutation: { kind: 'workflow', id: operation.id, edit } }, 'sources_written');
          const acknowledgement = operation.edit.operation === 'replace' ? await withWorkflowDocument(client, request, target, operation.edit.document, reference => commit({ operation: 'replace', document: reference })) : await commit(operation.edit);
          let reread: WorkflowReread;
          try {
            const source = await readWorkflowSource(client, request, target, operation.id);
            reread = await current() ? { status: 'observed', source } : { status: 'failed', error: 'Workspace authority changed during the authoritative reread' };
          } catch (error) { reread = { status: 'failed', error: error instanceof Error ? error.message : String(error) }; }
          return { kind: 'write', commit: { acknowledgement: { revision: acknowledgement.revision, configuration_revision: acknowledgement.configuration_revision ?? null }, reread } };
        }
      }
    };
    return operation.kind === 'tool_catalog'
      ? this.nativeConnection(resolve, run, native, signal)
      : this.nativeLane(id, resolve, run, native);
  }
  async classifyLocations(cwds: readonly string[], endpoint: string, authorityId?: string): Promise<SessionLocation[]> {
    this.route(endpoint);
    if (authorityId !== undefined && authorityId !== this.authorityId) throw new WorkspaceHostError('Workspace Host authority replaced', 'authority_replaced');
    if (cwds.length > 32) throw new Error('Host classification is bounded to 32 summaries');
    await this.refreshRegistrations();
    return cwds.map(cwd => this.classifyLocation(cwd));
  }
  private classifyLocation(cwd: string): SessionLocation {
    const registration = this.registrations.find(row => !row.removing && row.path === cwd);
    return registration ? { authorized: true, workspaceId: registration.id } : { authorized: false, reason: 'denied' };
  }
}

function validateWorkflowOperation(operation: WorkflowHostOperation) {
  const value = operation as unknown as Record<string, unknown> | null;
  const id = () => typeof value?.id === 'string' && value.id.length > 0 && value.id.length <= 64;
  const object = (field: unknown) => !!field && typeof field === 'object' && !Array.isArray(field);
  const fields = (allowed: string[]) => Object.keys(value ?? {}).every(key => allowed.includes(key));
  const choicesQuery = (query: unknown) => {
    if (!object(query)) return false;
    const row = query as Record<string, unknown>;
    return Number.isSafeInteger(row.offset) && Number(row.offset) >= 0
      && (row.type === 'models' && Object.keys(row).every(key => ['type', 'offset'].includes(key))
        || row.type === 'profiles' && typeof row.model === 'string' && row.model.length > 0 && row.model.length <= 256 && Object.keys(row).every(key => ['type', 'model', 'offset'].includes(key)));
  };
  const catalogCursor = (cursor: unknown) => {
    if (cursor == null) return true;
    if (!object(cursor)) return false;
    const row = cursor as Record<string, unknown>;
    return typeof row.version === 'string' && /^[0-9]{1,20}$/.test(row.version)
      && typeof row.domain === 'string' && /^[a-f0-9]{64}$/.test(row.domain)
      && Number.isInteger(row.offset) && Number(row.offset) >= 0 && Number(row.offset) <= 4294967295
      && Object.keys(row).every(key => ['offset', 'version', 'domain'].includes(key));
  };
  const catalogSession = (session: unknown) => {
    if (session === undefined) return true;
    if (!object(session)) return false;
    const row = session as Record<string, unknown>;
    return typeof row.id === 'string' && row.id.length > 0 && row.id.length <= 64
      && typeof row.cwd === 'string' && row.cwd.length > 0 && row.cwd.length <= 4096
      && Object.keys(row).every(key => ['id', 'cwd'].includes(key));
  };
  const valid = object(value) && (
    value!.kind === 'list' ? fields(['kind'])
      : value!.kind === 'enable' ? fields(['kind', 'id', 'expected_revision', 'enabled', 'expected_directory']) && typeof value!.expected_directory === 'string' && value!.expected_directory.length > 0 && id() && typeof value!.expected_revision === 'string' && typeof value!.enabled === 'boolean'
      : value!.kind === 'read' ? fields(['kind', 'id']) && id()
        : value!.kind === 'tool_catalog' ? fields(['kind', 'source', 'cursor', 'expected_scope', 'refresh', 'expected_directory', 'execution_session'])
          && (value!.source == null || typeof value!.source === 'string' && value!.source.length > 0 && value!.source.length <= 256)
          && (value!.source != null || value!.cursor == null && value!.expected_scope == null && value!.refresh !== true)
          && (value!.refresh === undefined || typeof value!.refresh === 'boolean')
          && (value!.refresh !== true || value!.cursor == null)
          && (value!.expected_scope == null || value!.expected_scope === 'user' || value!.expected_scope === 'workspace')
          && (value!.expected_directory === undefined || typeof value!.expected_directory === 'string' && value!.expected_directory.length > 0)
          && catalogCursor(value!.cursor) && catalogSession(value!.execution_session)
        : value!.kind === 'model_choices' ? fields(['kind', 'query', 'expected_revision']) && choicesQuery(value!.query) && (value!.expected_revision == null || typeof value!.expected_revision === 'string')
        : value!.kind === 'analyze' ? fields(['kind', 'id', 'document', 'generation', 'query']) && id() && object(value!.document) && typeof value!.generation === 'string' && value!.generation.length > 0 && value!.generation.length <= 64 && (value!.query == null || object(value!.query))
        : value!.kind === 'check' ? fields(['kind', 'id', 'document']) && id() && object(value!.document)
          : value!.kind === 'write' && fields(['kind', 'id', 'expected_revision', 'edit']) && id() && typeof value!.expected_revision === 'string' && object(value!.edit));
  if (!valid) throw new Error('Invalid Workflow operation');
}
