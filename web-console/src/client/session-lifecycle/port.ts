import type { AttachmentTarget, Request1, MethodResult, ViewSessionDeletionResult } from '../../../../protocol/app-server/v110';

export interface Admission {
  current(): boolean;
  validate(signal: AbortSignal): Promise<boolean>;
  sent?(): void;
}
export interface BranchSubmission {
  params: Extract<Request1, { method: 'session/submitBranch' }>['params'];
  accepted(result: Extract<MethodResult, { type: 'branch_accepted' }>): void;
}
export type Attached = Extract<MethodResult, { type: 'attached' }>;
export type FailureKind = 'unsent' | 'uncertain' | 'refused' | 'invalid-state' | 'stale-route' | 'capacity' | 'local';
export interface Observation {
  readonly generation: number;
  readonly target: AttachmentTarget;
  readonly nodeId: string;
  readonly intentRevision: number;
}
/** Actor-owned facts; SessionView only exposes this readonly projection. */
export interface LifecycleFacts {
  readonly attachmentIntent: 'wanted' | 'released';
  readonly attachmentIntentRevision: number;
  readonly attachmentObservation?: Observation;
  readonly attachment: 'detached' | 'attaching' | 'attached' | 'resynchronizing' | 'stale' | 'error';
  readonly target?: AttachmentTarget;
  readonly nodeId?: string;
  readonly nodeConversationId?: string;
  readonly attachmentNodeId?: string;
  readonly deleting?: boolean;
  readonly deletionRecovery?: 'committed_cleanup_pending' | 'committed_durability_uncertain';
  readonly deletionCommitted?: LifecycleFacts['deletionRecovery'];
  readonly recoveringDeletion?: boolean;
  readonly error?: string;
  /** Durable history only, by selection or after activation was refused for capacity. */
  /** The ownership generation read with the selected node, independent of sidebar updates. */
  readonly historyOwnership?: string;
  readonly passiveHistory?: 'observing' | 'capacity';
}
/** Finite I/O only. No lifecycle decisions or writable SessionView dependency. */
export interface SessionLifecyclePort {
  resolveNode(current: () => boolean, admission?: Admission, browse?: boolean): Promise<{ node: string; conversation: string; historyOwnership?: string }>;
  conversation(node: string, current: () => boolean): Promise<string>;
  admit(current: () => boolean): Promise<false | Admission>;
  attach(node: string, conversation: string, admission: Admission): Promise<Attached>;
  detach(target: AttachmentTarget, admission: Admission): Promise<void>;
  switchNode(target: AttachmentTarget | undefined, node: string, admission: Admission, branch?: BranchSubmission): Promise<Extract<MethodResult, { type: 'session' }>['session']>;
  delete(revision: string, admission: Admission): Promise<ViewSessionDeletionResult>;
  recover(admission: Admission): Promise<ViewSessionDeletionResult>;
  inspectDeletion(current: () => boolean): Promise<ViewSessionDeletionResult>;
  /** Complete after native checkpoint/subscription. Supplementary metadata
   * keeps this claim's observation guard without holding the operation open. */
  observeAttached(result: Attached, current: () => boolean, ready: () => void): Promise<void>;
  refresh(target: AttachmentTarget): Promise<void>;
  classify(error: unknown): FailureKind;
}
export const emptyFacts: LifecycleFacts = { attachmentIntent: 'released', attachmentIntentRevision: 0, attachment: 'detached' };
export const sameClaim = (a?: AttachmentTarget, b?: AttachmentTarget) => !!a && !!b && a.session_id === b.session_id
  && a.node_id === b.node_id && a.conversation_id === b.conversation_id && a.runtime_incarnation === b.runtime_incarnation && a.attachment_id === b.attachment_id;
