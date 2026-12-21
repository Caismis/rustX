/** Disposable presentation projections; no Session or Workspace authority. */
export interface DraftConversation {
  workspaceId: string; binding: string; focus: () => void;
}
export interface SessionNode {
  id: string; title: string; pendingInteraction?: 'approval' | 'plan-review' | 'question';
  runtimeStatus?:{state:import('../primitives/StateDot').StateDotState;labels:string[]}; statusUnavailable?:boolean;
  running: boolean; runningSubagentCount: number; forking?: boolean;
  updatedAt: number; observation?: string; viewOpen?: boolean; pinned?: boolean;
  taskMark?: ReactNode; taskHover?: ReactNode;
}
export interface GroupNode {
  templateEligible?: boolean
  key: string; workspaceId: string | undefined; cwd: string | undefined; createdAt: number | undefined;
  label: string; removing?: true; sessionCount: number; expanded: boolean; containsCurrent: boolean; sessions: readonly SessionNode[];
}
export interface SearchResultNode extends Omit<SessionNode, 'updatedAt'> { workspace: string; snippet?: string }
import type { ReactNode } from 'react';
