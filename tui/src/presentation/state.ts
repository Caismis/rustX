import type { DisplayInteraction } from './interaction-display.ts';
/**
 * The one TypeScript state model of the runtime projection.
 *
 * This state is **ephemeral, replaceable, and derived entirely from Runtime
 * Client facts**. It is not canonical conversation history, not execution
 * state, not mailbox state, not background ownership, not model or session
 * authority, not Agent Status, not capability state, and not durability. It
 * is a render cache.
 *
 * The governing invariant: given a fresh authoritative snapshot, the complete
 * meaningful UI state is reconstructable — no hidden local conversation log,
 * no client-side semantic history inference, and no Pi session object holding
 * anything the snapshot does not.
 *
 * Reasoning and refusal stay distinct presentation kinds all the way through.
 * Flattening either into generic assistant text here would make the client a
 * second interpreter of model output.
 */

import type {
  AgentStatusView,
  ApprovalMode,
  AttemptId,
  AttemptModelView,
  CapabilityView,
  ContentBlockIndex,
  ConversationId,
  ForegroundToolExecution,
  InboundDiagnostics,
  MessageBlock,
  MessageId,
  ModelUsage,
  RuntimeClientAttemptPhase,
  RuntimeClientJob,
  RuntimeClientContextView,
  RuntimeClientCursor,
  RuntimeClientResourcesView,
  RuntimeClientAgent,
  RuntimeClientTranscriptCursor,
  InteractionSettlement,
  InteractionSubject,
  PublicationAudit,
  SessionModelView,
  TodoSnapshot,
  ToolCallId,
  ToolId,
} from "../protocol/app-server.ts";

/** One committed canonical message, exactly as the runtime committed it. */
export interface TranscriptCommitted {
  /** Native entry still has facts that can change outside the current window. */
  nativeFactsPending?: boolean;
  /** Loaded bounded native occurrence slots; independent C content and J lifecycle. */
  toolCalls?: ForegroundToolExecution[];
  completedResponse?: import("../protocol/app-server.ts").RuntimeClientTranscriptEntry["completed_response"];
  turnProcess?: import("../protocol/app-server.ts").RuntimeClientTranscriptEntry["turn_process"];
  kind: "committed";
  /** Stable identity for rendering. Never derived from list position. */
  key: string;
  messageId: MessageId;
  /** The committing attempt, absent for runtime-admitted commits. */
  attemptId?: AttemptId;
  /** The durable transcript position; never the Runtime Client event cursor. */
  cursor: RuntimeClientTranscriptCursor;
  message: MessageBlock;
}

/** One block of the assistant message currently streaming. */
export type StreamingBlock =
  | { kind: "text"; blockIndex: ContentBlockIndex; text: string }
  | { kind: "reasoning"; blockIndex: ContentBlockIndex; text: string }
  | { kind: "refusal"; blockIndex: ContentBlockIndex; text: string }
  | {
      kind: "tool_call";
      blockIndex: ContentBlockIndex;
      callId?: ToolCallId;
      toolId?: ToolId;
      name: string;
      /** Accumulated JSON argument fragments. Carried, never parsed. */
      argumentsText: string;
    };

/** The assistant message being assembled by the active attempt. */
export interface StreamingMessage {
  kind: "streaming";
  key: string;
  attemptId?: AttemptId;
  attemptSource?: import("../protocol/app-server.ts").AttemptIdentitySource;
  messageId: MessageId;
  blocks: StreamingBlock[];
}

/** A noncanonical Assistant publication audit shown as historical output. */
export interface TranscriptPublicationAudit {
  kind: "publication_audit";
  key: string;
  cursor: RuntimeClientTranscriptCursor;
  audit: PublicationAudit;
}

/** A historical interaction request audit, never an actionable prompt. */
export interface TranscriptInteractionRequested {
  kind: "interaction_requested";
  key: string;
  cursor: RuntimeClientTranscriptCursor;
  eventId: string;
  timestamp: string;
  attemptId?: string | null;
  turnId?: string | null;
  interactionId: string;
  subject: InteractionSubject;
}

/** A historical interaction settlement audit, never a live waiter. */
export interface TranscriptInteractionSettled {
  kind: "interaction_settled";
  key: string;
  cursor: RuntimeClientTranscriptCursor;
  eventId: string;
  timestamp: string;
  attemptId?: string | null;
  turnId?: string | null;
  interactionId: string;
  settlement: InteractionSettlement;
}

/** A committed Session configuration change: a concise notice, never a prompt. */
export interface TranscriptConfigurationApplied {
  kind: "configuration_applied";
  key: string;
  cursor: RuntimeClientTranscriptCursor;
  change: import("../protocol/app-server.ts").ConfigurationChange;
}

/** One entry of the rendered transcript. */
export type TranscriptEntry =
  | { kind: "attempt_terminal"; key: string; cursor: RuntimeClientTranscriptCursor; turn: Extract<import("../protocol/app-server.ts").RuntimeClientTranscriptItem, { type: "attempt_terminal" }>["turn"] }
  | TranscriptCommitted
  | StreamingMessage
  | TranscriptPublicationAudit
  | TranscriptInteractionRequested
  | TranscriptInteractionSettled
  | TranscriptConfigurationApplied;

/** The client-visible view of the current or latest attempt. */
export interface AttemptPresentation {
  attemptId?: AttemptId;
  attemptSource?: import("../protocol/app-server.ts").AttemptIdentitySource;
  phase: RuntimeClientAttemptPhase;
  turn: number;
  lastUsage?: ModelUsage;
  /**
   * The immutable model this attempt froze at admission.
   *
   * Distinct from {@link PresentationState.sessionModel}: while this attempt
   * runs on A and the session moved to B, this stays A.
   */
  model?: AttemptModelView;
  executionSettings?: import("../protocol/app-server.ts").AdmittedSettings;
  /** Foreground tool executions in call-assembly order. */
  foreground: ForegroundToolExecution[];
}

export interface PresentationState {
  statistics?: import("../protocol/app-server.ts").RuntimeClientTranscriptPage["statistics"];
  goal: import("../protocol/app-server.ts").RuntimeClientGoalView | null;
  settingsEvidence: import("../protocol/app-server.ts").SettingsEvidence;
  workflows: import("../protocol/app-server.ts").WorkflowSnapshot;
  conversationId: ConversationId;
  /** The cursor this state is consistent through. */
  cursor: RuntimeClientCursor;
  /** Loaded durable transcript plus at most one streaming assistant message. */
  transcript: TranscriptEntry[];
  /** Exclusive durable cursor for the next older page. */
  transcriptNextCursor?: RuntimeClientTranscriptCursor;
  attempt?: AttemptPresentation;
  inbound: InboundDiagnostics;
  /** Runtime-owned live interactions, reconstructed from snapshot/events. */
  pendingInteractions: DisplayInteraction[];
  publicationSettlements: import("../../../protocol/app-server/v86.ts").RuntimeClientPublicationSettlementRecord[];
  deferredTranscriptEntries: import("../../../protocol/app-server/v86.ts").CheckpointPageItem[];
  messageDescriptors: import("../../../protocol/app-server/v86.ts").RuntimeClientMessageDescriptor[];
  jobs: RuntimeClientJob[];
  agents: RuntimeClientAgent[];
  /**
   * Composed Agent Statuses in runtime composition order, oldest first.
   *
   * This mirrors the runtime's bounded composition window exactly — it is
   * not a client-owned history. A composed status is a historical fact of the
   * conversation, so nothing here is cleared when a later attempt starts, and
   * a fresh snapshot rebuilds the same list without consulting the state it
   * replaces. Where each status is drawn is derived from the runtime facts it
   * carries (see `agentStatusAnchor` in `./selectors.ts`), never from its
   * position in this array and never from when it arrived.
   */
  statuses: AgentStatusView[];
  context: RuntimeClientContextView;
  /** Terminal Summary notices already superseded by a locally observed checkpoint. */
  dismissedCompactionNotices?: readonly string[];
  capabilities: CapabilityView;
  /** The active runtime resource generation: context files, agent profile. */
  resources: RuntimeClientResourcesView;
  /** Published origins for visible qualified Skills when the inspection is deferred. */
  pluginSkillOrigins?: readonly import('../../../protocol/app-server/v86.ts').SkillProvenance[];
  /** The session's *desired* model configuration. */
  sessionModel: SessionModelView | null;
  /** Availability and deferral published by the native Session model owner. */
  modelStatus: import("../../../protocol/app-server/v86.ts").RuntimeClientModelStatus | null;
  /**
   * The attached Agent runtime's frozen native Agent Extension composition.
   *
   * `null` means the runtime published no authoritative composition to
   * project (historical-only inspection), not "no extensions". The
   * distinction between an absent extension and a disabled contributor lives
   * inside the value itself.
   */
  effectivePlugins: import("../protocol/app-server.ts").EffectivePlugins | null;
  /** True once runtime drain begins; shutdown responses complete at quiescence. */
  runtimeShutdown: boolean;
  /**
   * The runtime's explicit degraded state, when it has entered one.
   *
   * While set, no new durable admission or execution work may begin. It is a
   * runtime-published fact: nothing here decides that a runtime is degraded,
   * and nothing here decides that it has recovered.
   */
  durabilityFailure: import("../protocol/app-server.ts").RuntimeDurabilityFailure | null;
  /**
   * The conversation's task list, as the runtime derived it from canonical
   * history. `undefined` before the first snapshot arrives, and whenever the
   * attached runtime composes no Todo Agent Extension — see
   * {@link isTodoComposed} for the composition fact itself.
   */
  todos?: TodoSnapshot;
  /** Approval policy of the published configuration generation. */
  effectiveApprovalMode: ApprovalMode;
}

/** Whether the attempt is doing work the UI should show as busy. */
export function isAttemptActive(state: PresentationState): boolean {
  const phase = state.attempt?.phase.type;
  return phase === "admitted" || phase === "running";
}
