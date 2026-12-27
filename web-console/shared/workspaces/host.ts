import type { McpProbeResult, ModelProbeOutcome, ModelProbeSource, PluginDiagnostic, PluginInventoryPage, PluginList, PluginRefresh, PluginRefreshResult, SourceMutation, SourceScope, SourceSettings, SourceTarget } from '../../../protocol/app-server/v105.ts';
import type { AttachmentTarget, CanonicalContentLocator, SessionFileReference } from '../../../protocol/app-server/v105.ts';
import type { ErrorData, WorkflowAnalysisReport, WorkflowAnalysisQuery, WorkflowCheckReport, WorkflowFileDocument, WorkflowLibrary, WorkflowModelChoices, WorkflowModelChoicesQuery, WorkflowToolCatalog, WorkflowToolCatalogCursor } from '../../../protocol/app-server/v105.ts';
import type { WorkflowEdit, WorkflowSource } from '../../../protocol/app-server/workflow-documents.ts';
import type { DocumentRequest, DocumentResult } from '../documents.ts';
import type { FileBytes, FileReadOptions } from '../file-preview.ts';
export interface DeliveryRead { agent_id?: string; target: AttachmentTarget; locator: CanonicalContentLocator; delivery_index: number; read?: FileReadOptions }
export interface DeliveryBytes extends FileBytes { file: SessionFileReference }
export type ResourceTransferMutation = Extract<SourceMutation, { kind: 'resource_transfer' }>;
type PluginConfigMutation = Extract<Extract<SourceMutation, { kind: 'config' }>['mutation'], { unit: `plugin_${string}` | 'source_tools' }>;
export type PluginSourceMutation = Extract<SourceMutation, { kind: 'plugin_directory' }> | { kind: 'config'; mutation: PluginConfigMutation };
export type WorkspacePluginOperation = ({
  kind: 'plugin_list'; query: Omit<PluginList, 'target'>;
} | {
  kind: 'plugin_refresh'; refresh: Omit<PluginRefresh, 'target'>;
} | {
  kind: 'plugin_write'; expected_revision: string; mutation: PluginSourceMutation;
}) & { scope: WorkspaceAuthorityScope; native: string; expected_directory?: string; execution_session?: string };
export type WorkspaceConfigurationOperation =
  | (({ kind: 'read' } | { kind: 'reconcile' } | { kind: 'mcp_probe'; id: string; expected_revision: string } | { kind: 'model_probe'; model: string; source: ModelProbeSource } | { kind: 'write'; expected_revision: string; mutation: SourceMutation }) & { expected_directory?: string })
  | { kind: 'transfer'; scope: WorkspaceAuthorityScope; native: string; expected_directory: string; expected_revision: string; mutation: ResourceTransferMutation };
/** The separate authoritative read attempted after a confirmed write. It may
 * succeed or fail without changing the fact that the write committed. */
export type WorkspaceConfigurationReread =
  | { status: 'observed'; projection: SourceSettings }
  | { status: 'failed'; error: unknown };
/** One confirmed native configuration mutation. The acknowledgement is exactly
 * the fact that this mutation committed and the revision it committed at; it is
 * never a projection, an application observation, or a read outcome. */
export interface WorkspaceConfigurationCommit {
  acknowledgement: { target: SourceTarget; revision: string };
  reread: WorkspaceConfigurationReread;
}
/** A Workspace configuration operation outcome: acknowledgement and
 * authoritative reread stay distinct facts for a write, so a failed reread can
 * never be mistaken for an uncommitted write. */
export type WorkspacePluginResult =
  | { kind: 'plugin_list'; page: PluginInventoryPage }
  | { kind: 'plugin_refresh'; result: PluginRefreshResult }
  | { kind: 'plugin_write'; revision: string; diagnostics?: PluginDiagnostic[] };
export type WorkspaceConfigurationResult =
  | { kind: 'transfer' }
  | { kind: 'mcp_probe'; result: McpProbeResult }
  | { kind: 'model_probe'; outcome: ModelProbeOutcome }
  | { kind: 'read' | 'reconcile'; projection: SourceSettings }
  | { kind: 'write'; commit: WorkspaceConfigurationCommit };
/** One native Workflow file operation on one registered Workspace's own
 * files (Issue #491). */
export type WorkflowHostOperation =
  | { kind: 'list' }
  | { kind: 'read'; id: string }
  | { kind: 'model_choices'; query: WorkflowModelChoicesQuery; expected_revision?: string | null }
  | { kind: 'tool_catalog'; source?: string | null; cursor?: WorkflowToolCatalogCursor | null; expected_scope?: SourceScope | null; refresh?: boolean; expected_directory?: string; execution_session?: { id: string; cwd: string } }
  | { kind: 'enable'; expected_directory: string; id: string; expected_revision: string; enabled: boolean }
  | { kind: 'analyze'; id: string; document: WorkflowFileDocument; generation: string; query?: WorkflowAnalysisQuery }
  | { kind: 'check'; id: string; document: WorkflowFileDocument }
  | { kind: 'write'; id: string; expected_revision: string; edit: WorkflowEdit };
/** The separate authoritative read attempted after a confirmed Workflow
 * write; its failure never turns the committed write into a failed one. */
export type WorkflowReread = { status: 'observed'; source: WorkflowSource } | { status: 'failed'; error: string };
export interface WorkflowCommit {
  acknowledgement: { revision: string; configuration_revision: string | null };
  reread: WorkflowReread;
}
export type WorkflowHostResult =
  | { kind: 'list'; library: WorkflowLibrary }
  | { kind: 'read'; source: WorkflowSource }
  | { kind: 'model_choices'; choices: WorkflowModelChoices }
  | { kind: 'tool_catalog'; catalog: WorkflowToolCatalog }
  | { kind: 'enable'; revision: string }
  | { kind: 'analyze'; report: WorkflowAnalysisReport }
  | { kind: 'check'; report: WorkflowCheckReport }
  | { kind: 'write'; commit: WorkflowCommit };
/** Product Host contract. No rustX trust, configuration, or Session ownership. */
export interface TemplatePreview {
  files: string[];
  revision: string;
  userSources: string[];
  pythonOmitted: boolean;
  pluginManifests: string[];
  reviewMcp: boolean;
  reviewHooks: boolean;
}
export type WorkspaceParent = Pick<ClientDirectory, 'path' | 'identity'>;
export interface ManagedWorkspaceRequest {
  parent?: WorkspaceParent;
  operationId: string;
  displayName: string;
  sourceId?: string;
  revision?: string;
}
export type ManagedWorkspaceLookup = { status: 'created'; id: string } | { status: 'missing' | 'pending' | 'removed' };
export interface ProductHostWorkspace {
  id: string;
  displayName: string;
  location: string;
  displayPath: string;
  removing?: true;
  templateEligible?: boolean;
  managed?: { operationId: string; sourceId?: string; sourceName?: string };
}
export interface WorkspaceAuthorityScope {
  /** Product Host process identity, independent of registration metadata. */
  readonly authorityId: string;
  /** With authorityId, the authority scope; compared only by normalized identity. */
  readonly endpoint: string;
}
export interface ClientBrowseInfo {
  environment_id: string;
  home: string;
  cwd: string;
  roots: string[];
  capabilities: string[];
}
export interface ClientDirectory {
  identity: { device: string; inode: string };
  path: string;
  home: string;
  breadcrumbs: string[];
  entries: { name: string; hidden: boolean; symlink: boolean }[];
  hidden_count: number;
  next_cursor?: string;
}
export interface WorkspaceLaunchFailure { path: string; kind?: string; registeredPath?: string }
export interface WorkspaceCatalog extends WorkspaceAuthorityScope {
  launchFailures?: WorkspaceLaunchFailure[];
  workspaces: ProductHostWorkspace[];
  preferredWorkspace?: string;
  nativeStepPreview?: true;
  workspaceManagement?: true;
}
export interface WorkspaceSelectionIntent { client: string; sequence: number }
export type SessionLocation =
  | { authorized: false; reason: 'denied' }
  | { authorized: false; reason: 'unavailable'; clientCatalogWorkspaceId?: string }
  | { authorized: true; workspaceId?: string };
/** Validate the current positional contract before any display or admission consumer. */
export function validateLocations(value: unknown, count: number): asserts value is SessionLocation[] {
  if (!Array.isArray(value) || value.length !== count || value.some(row => !row ||
    (row.authorized !== true && row.authorized !== false) ||
    (row.authorized === false && (!['denied', 'unavailable'].includes(row.reason)
      || (row.clientCatalogWorkspaceId !== undefined && (row.reason !== 'unavailable' || typeof row.clientCatalogWorkspaceId !== 'string')))) ||
    (row.authorized === true && row.workspaceId !== undefined && typeof row.workspaceId !== 'string'))) {
    throw new Error('Invalid Workspace classification');
  }
}
/** Typed Product Host failures stay independent of the browser client. */
export class WorkspaceHostError extends Error {
  readonly kind?: string;
  readonly uncertain: boolean;
  /** The typed native rejection the Host relayed, when one exists. */
  readonly native?: ErrorData;
  constructor(message: string, kind?: string, uncertain = false, native?: ErrorData) {
    super(message);
    this.name = 'WorkspaceHostError';
    this.kind = kind;
    this.uncertain = uncertain;
    this.native = native;
  }
}
export class WorkspaceRegisteredElsewhere extends WorkspaceHostError {
  readonly registeredPath: string;
  constructor(registeredPath: string) {
    super(`Folder already registered at ${registeredPath}`, 'registered-elsewhere');
    this.registeredPath = registeredPath;
  }
}
/** Source/authority facts shared by content retention and presentation. */
export function fileSourceFailure(cause: unknown): 'authorization_revoked' | 'obsolete' | 'source_missing' | 'source_unavailable' | 'source_changed' | 'too_large' | 'capacity' | undefined {
  if (!(cause instanceof WorkspaceHostError)) return;
  if (cause.kind === 'authority_replaced') return 'authorization_revoked';
  if (['stale_attachment', 'stale_runtime', 'unknown_session', 'unknown_node'].includes(cause.kind ?? '')) return 'obsolete';
  if (cause.native?.kind === 'session_file_read') {
    switch (cause.native.reason) {
      case 'unauthorized': return 'authorization_revoked';
      case 'missing': return 'source_missing';
      case 'unavailable': case 'not_regular': return 'source_unavailable';
      case 'replaced': return 'source_changed';
      case 'too_large': case 'capacity': return cause.native.reason;
    }
  }
  switch (cause.kind) {
    case 'authorization_revoked': case 'obsolete': case 'source_missing': case 'source_unavailable': case 'source_changed': case 'too_large': case 'capacity': return cause.kind;
  }
}
/** Private physical facts, independent of cancellation/publication intent.
 * A lost document carrier can conceal either its native reread or converter. */
export type SettlementFailureKind = 'file_settlement_unknown' | 'converter_settlement_unknown' | 'document_settlement_unknown';
export function settlementFailureKind(cause: unknown): SettlementFailureKind | undefined {
  if (!(cause instanceof WorkspaceHostError)) return;
  switch (cause.kind) {
    case 'file_settlement_unknown':
    case 'converter_settlement_unknown':
    case 'document_settlement_unknown': return cause.kind;
  }
}

export interface ProductHostWorkspaces {
  openDeliveryPreview?(scope: WorkspaceAuthorityScope, read: DeliveryRead, signal: AbortSignal): Promise<import('../file-preview.ts').FilePreviewOperation>;
  openWorkspacePreview?(scope: WorkspaceAuthorityScope, call: import('./workbench.ts').WorkbenchCall, signal: AbortSignal): Promise<import('../file-preview.ts').FilePreviewOperation>;
  /** Targeted change hints. Initial version is native-authorized after the
   * watcher is ready; every hint still requires a fresh authorized probe. */
  observeDelivery?(scope: WorkspaceAuthorityScope, read: DeliveryRead, file: SessionFileReference, changed: () => void, signal: AbortSignal): Promise<import('../file-observation.ts').PreviewObservation>;
  observeWorkspaceFile?(scope: WorkspaceAuthorityScope, call: import('./workbench.ts').WorkbenchCall, changed: () => void, signal: AbortSignal): Promise<import('../file-observation.ts').PreviewObservation>;
  workbench?(scope: WorkspaceAuthorityScope, call: import('./workbench.ts').WorkbenchCall, signal?: AbortSignal): Promise<import('./workbench.ts').WorkbenchResult>;
  previewDocument?(scope: WorkspaceAuthorityScope, request: DocumentRequest, signal?: AbortSignal): Promise<DocumentResult>;
  desktopCatalog?(scope: WorkspaceAuthorityScope, refresh?: boolean): Promise<import('./desktop.ts').DesktopCatalog>;
  openWorkspace?(scope: WorkspaceAuthorityScope, target: import('./desktop.ts').DesktopTarget, application: import('./desktop.ts').DesktopAppId): Promise<import('./desktop.ts').DesktopLaunch>;
  readDelivery?(scope: WorkspaceAuthorityScope, read: DeliveryRead, signal?: AbortSignal): Promise<DeliveryBytes>;
  settingsUpload?: import('./settings-upload.ts').SettingsUpload;
  configureWorkspace?(id: string, endpoint: string, operation: WorkspaceConfigurationOperation): Promise<WorkspaceConfigurationResult>;
  configureWorkspacePlugins?(id: string, endpoint: string, operation: WorkspacePluginOperation): Promise<WorkspacePluginResult>;
  /** Workflow file authoring in one registration of exactly `scope`, the
   * Product Host authority that admitted the transaction, on exactly the
   * native App Server `native` (its `initialize` authority identity) the
   * transaction was bound to. The two are separate constraints: the Host
   * checks `native` against the connection it opened, after initializing it
   * and before dispatching anything. */
  workflowWorkspace?(scope: WorkspaceAuthorityScope, native: string, id: string, operation: WorkflowHostOperation, signal?: AbortSignal): Promise<WorkflowHostResult>;
  listWorkspaces(signal?: AbortSignal): Promise<WorkspaceCatalog>;
  workspaceBrowseInfo?(scope: WorkspaceAuthorityScope, signal?: AbortSignal): Promise<ClientBrowseInfo>;
  listClientDirectory?(scope: WorkspaceAuthorityScope, path: string, filter?: string, signal?: AbortSignal, cursor?: string): Promise<ClientDirectory>;
  createClientDirectory?(scope: WorkspaceAuthorityScope, parent: string, name: string, signal?: AbortSignal): Promise<string>;
  inspectTemplate?(scope: WorkspaceAuthorityScope, id: string, signal?: AbortSignal): Promise<TemplatePreview>;
  setTemplateEligibility?(scope: WorkspaceAuthorityScope, id: string, eligible: boolean, revision?: string): Promise<void>;
  createManagedWorkspace?(scope: WorkspaceAuthorityScope, request: ManagedWorkspaceRequest, signal?: AbortSignal): Promise<string>;
  lookupManagedWorkspace?(scope: WorkspaceAuthorityScope, operationId: string, signal?: AbortSignal): Promise<ManagedWorkspaceLookup>;
  deleteManagedWorkspace?(scope: WorkspaceAuthorityScope, id: string): Promise<void>;
  registerClientWorkspace?(scope: WorkspaceAuthorityScope, path: string, displayName?: string, signal?: AbortSignal): Promise<string>;
  /** Each metadata write must validate this expected scope at execution, before changing registrations. */
  renameWorkspace(scope: WorkspaceAuthorityScope, id: string, displayName: string): Promise<void>;
  reorderWorkspace(scope: WorkspaceAuthorityScope, id: string, before?: string): Promise<void>;
  selectWorkspace(scope: WorkspaceAuthorityScope, id: string, intent: WorkspaceSelectionIntent): Promise<void>;
  removeWorkspace(scope: WorkspaceAuthorityScope, id: string): Promise<void>;
  resolveWorkspace(id: string, endpoint: string): Promise<{ cwd: string }>;
  /** Authorization is independent of registration. Exact Host-owned classification, bounded to a page. */
  classifyLocations(cwds: readonly string[], endpoint: string, authorityId?: string, signal?: AbortSignal): Promise<SessionLocation[]>;
}
