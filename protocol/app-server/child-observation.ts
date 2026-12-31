import type { AgentObservation, AgentObservationCursor, RuntimeClientCheckpoint, RuntimeClientSnapshot } from './v108.ts';
import { checkpointCursor, validateObservationCut } from './observation.ts';
import { checkpointSnapshot, contentBindings } from './projection.ts';

export class ChildObservation {
  phase: 'checkpointLoading' | 'liveFollowing' | 'durableOnly' | 'resyncRequired' | 'unavailable' = 'checkpointLoading';
  checkpoint?: RuntimeClientCheckpoint;
  snapshot?: RuntimeClientSnapshot;
  cursor?: AgentObservationCursor;
  appliedCursor?: AgentObservationCursor;
  get content() { return this.snapshot ? contentBindings(this.snapshot) : []; }
  readonly agentId: string; readonly conversationId: string; readonly activationId: string;
  constructor(agentId: string, conversationId: string, activationId: string) { this.agentId = agentId; this.conversationId = conversationId; this.activationId = activationId; }
  private identity(cursor: Pick<AgentObservationCursor, "agent_id" | "conversation_id" | "activation_id">) {
    return cursor.agent_id === this.agentId && cursor.conversation_id === this.conversationId && cursor.activation_id === this.activationId;
  }
  apply(observation: AgentObservation) {
    if (observation.type === 'unchanged') {
      if (!this.identity(observation.cursor) || !this.cursor || this.phase !== 'liveFollowing'
        || checkpointCursor(observation.cursor.cursor) > BigInt(this.cursor.cursor)) throw new Error('Unconfirmed Child observation.');
      return;
    }
    if (!this.identity(observation)) throw new Error('Child activation was replaced.');
    if (observation.type === 'resync_required') {
      this.phase = 'resyncRequired';
      this.cursor = undefined;
      return;
    }
    const {checkpoint, cursor, source} = observation;
    if (source === 'live' && (!cursor || !this.identity(cursor) || cursor.cursor !== checkpoint.cursor)) throw new Error('Child checkpoint cursor mismatch.');
    if (source === 'durable_only' && cursor) throw new Error('DurableOnly cannot have a live cursor.');
    if (cursor && this.phase === 'durableOnly') return;
    const version = checkpointCursor(checkpoint.cursor);
    if (cursor && this.appliedCursor && version < BigInt(this.appliedCursor.cursor)) return;
    if (checkpoint.snapshot.conversation_id !== this.conversationId) throw new Error('Child checkpoint identity mismatch.');
    validateObservationCut(checkpoint.read_cut, this.conversationId, this.activationId);
    this.checkpoint = checkpoint;
    this.snapshot = checkpointSnapshot(checkpoint);
    this.cursor = cursor ?? undefined;
    if (cursor) this.appliedCursor = cursor;
    this.phase = cursor ? 'liveFollowing' : 'durableOnly';
  }
}
