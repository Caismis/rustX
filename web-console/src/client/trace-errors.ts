import type { ErrorData } from '../../../protocol/app-server/v103';
import type { Translate } from '../locale/translation';
import {
  ConnectionClosedError,
  OutcomeUncertain,
  RequestAdmissionDeferred,
  RequestNotDispatched,
  RpcFailure,
  TraceOfflineError,
  TraceScopeReplacedError,
} from './errors';

export type TraceReadErrorKind =
  | 'read_cut_expired'
  | 'offline'
  | 'stale_scope'
  | 'not_found'
  | 'unavailable'
  | 'capacity'
  | 'unknown';

export interface FormattedTraceError {
  readonly summary: string;
  readonly detail?: string;
  readonly kind: TraceReadErrorKind;
  readonly retryable: boolean;
}

const RPC_ERROR_KIND_MAP: Readonly<Record<string, TraceReadErrorKind>> = {
  read_cut_expired: 'read_cut_expired',
  connection_closed: 'offline',
  server_draining: 'offline',
  not_initialized: 'offline',
  outcome_unknown: 'offline',
  committed_durability_uncertain: 'offline',
  delivery_cancelled: 'stale_scope',
  observation_cancelled: 'stale_scope',
  subscription_superseded: 'stale_scope',
  stale_attachment: 'stale_scope',
  stale_runtime: 'stale_scope',
  resync_required: 'stale_scope',
  unknown_session: 'not_found',
  unknown_node: 'not_found',
  unknown_agent: 'not_found',
  unknown_subagent: 'not_found',
  unknown_job: 'not_found',
  environment_resource_not_found: 'not_found',
  request_capacity: 'capacity',
  observation_capacity_exceeded: 'capacity',
  residency_capacity: 'capacity',
  attachment_capacity: 'capacity',
  environment_capacity_or_conflict: 'capacity',
  response_too_large: 'capacity',
  catalog_item_too_large: 'capacity',
  content_source_unavailable: 'unavailable',
  observation_unavailable: 'unavailable',
  execution_unavailable: 'unavailable',
  agent_history_unavailable: 'unavailable',
  subagent_history_unavailable: 'unavailable',
  environment_unauthorized: 'unavailable',
  invalid_range: 'unavailable',
  response_serialization_failed: 'unavailable',
  auxiliary: 'unavailable',
  session_file_read: 'unavailable',
  operation_failed: 'unavailable',
};

function classifyRpcKind(kind: ErrorData['kind'] | string | undefined): TraceReadErrorKind {
  if (!kind) return 'unknown';
  return RPC_ERROR_KIND_MAP[kind] ?? 'unknown';
}

function extractRpcKind(error: unknown): string | undefined {
  if (error instanceof RpcFailure) return error.error.data?.kind;
  if (error && typeof error === 'object' && 'error' in error) {
    const inner = (error as { error?: { data?: { kind?: unknown } } }).error;
    if (typeof inner?.data?.kind === 'string') return inner.data.kind;
  }
  return undefined;
}

export function classifyTraceError(error: unknown): TraceReadErrorKind {
  if (error instanceof TraceScopeReplacedError) return 'stale_scope';
  if (error instanceof TraceOfflineError || error instanceof ConnectionClosedError || error instanceof OutcomeUncertain) {
    return 'offline';
  }
  if (typeof DOMException !== 'undefined' && error instanceof DOMException && error.name === 'AbortError') {
    return 'stale_scope';
  }
  if (error instanceof RequestAdmissionDeferred) return 'capacity';
  if (error instanceof RequestNotDispatched) return error.reason ?? 'offline';
  const rpcKind = extractRpcKind(error);
  if (rpcKind !== undefined) return classifyRpcKind(rpcKind);
  if (error && typeof error === 'object' && 'traceErrorKind' in error) {
    const tagged = (error as { traceErrorKind?: unknown }).traceErrorKind;
    if (
      tagged === 'read_cut_expired'
      || tagged === 'offline'
      || tagged === 'stale_scope'
      || tagged === 'not_found'
      || tagged === 'unavailable'
      || tagged === 'capacity'
      || tagged === 'unknown'
    ) {
      return tagged;
    }
  }
  return 'unknown';
}

export function isReadCutExpiredError(error: unknown): boolean {
  return classifyTraceError(error) === 'read_cut_expired';
}

export function isOfflineTraceError(error: unknown): boolean {
  return classifyTraceError(error) === 'offline';
}

export function isReplacedScopeError(error: unknown): boolean {
  return classifyTraceError(error) === 'stale_scope';
}

export function rawTraceErrorDetail(error: unknown): string | undefined {
  if (error == null) return undefined;
  const raw = error instanceof Error ? error.message : typeof error === 'string' ? error : String(error);
  const trimmed = raw.trim();
  return trimmed ? trimmed.slice(0, 512) : undefined;
}

export function formatTraceError(
  error: unknown,
  t: Translate,
  kindOverride?: TraceReadErrorKind,
): FormattedTraceError {
  const classified = classifyTraceError(error);
  const kind = kindOverride ?? classified;
  const detail = rawTraceErrorDetail(error);
  switch (kind) {
    case 'read_cut_expired':
      return { summary: t('trajectory:error.read-cut-expired'), detail, kind, retryable: true };
    case 'offline':
      return { summary: t('trajectory:error.offline'), detail, kind, retryable: true };
    case 'stale_scope':
      return { summary: t('trajectory:error.stale-scope'), detail, kind, retryable: true };
    case 'not_found':
      return { summary: t('trajectory:error.not-found'), detail, kind, retryable: false };
    case 'capacity':
      return { summary: t('trajectory:error.capacity'), detail, kind, retryable: true };
    case 'unavailable':
    case 'unknown':
      return { summary: t('trajectory:error.unavailable'), detail, kind, retryable: true };
  }
}
