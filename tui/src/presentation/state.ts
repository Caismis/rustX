import type { DisplayInteraction } from './interaction-display.ts';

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
  | { kind: "workflow_delivery"; key: string; cursor: RuntimeClientTranscriptCursor; item: Extract<import("../protocol/app-server.ts").RuntimeClientTranscriptItem, { type: "workflow_delivery" }> }
  | { kind: "attempt_terminal"; key: string; cursor: RuntimeClientTranscriptCursor; turn: Extract<import("../protocol/app-server.ts").RuntimeClientTranscriptItem, { type: "attempt_terminal" }>["turn"] }
  | TranscriptCommitted
  | StreamingMessage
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
  cursor: RuntimeClientCursor;
  transcript: TranscriptEntry[];
  transcriptNextCursor?: RuntimeClientTranscriptCursor;
  attempt?: AttemptPresentation;
  inbound: InboundDiagnostics;
  pendingInteractions: DisplayInteraction[];
  deferredTranscriptEntries: import("../../../protocol/app-server/v100.ts").CheckpointPageItem[];
  messageDescriptors: import("../../../protocol/app-server/v100.ts").RuntimeClientMessageDescriptor[];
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
  dismissedCompactionNotices?: readonly string[];
  capabilities: CapabilityView;
  resources: RuntimeClientResourcesView;
  pluginSkillOrigins?: readonly import('../../../protocol/app-server/v100.ts').SkillProvenance[];
  sessionModel: SessionModelView | null;
  modelStatus: import("../../../protocol/app-server/v100.ts").RuntimeClientModelStatus | null;
  effectivePlugins: import("../protocol/app-server.ts").EffectivePlugins | null;
  runtimeShutdown: boolean;
  durabilityFailure: import("../protocol/app-server.ts").RuntimeDurabilityFailure | null;
  todos?: TodoSnapshot;
  effectiveApprovalMode: ApprovalMode;
}

/** Whether the attempt is doing work the UI should show as busy. */
export function isAttemptActive(state: PresentationState): boolean {
  const phase = state.attempt?.phase.type;
  return phase === "admitted" || phase === "running";
}
