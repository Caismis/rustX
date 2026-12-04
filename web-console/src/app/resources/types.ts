import type { SourceScope, WorkflowToolSource } from '../../../../protocol/app-server/v85';

export type ResourceModule = 'subagents' | 'mcp' | 'skills' | 'hooks';
export interface McpFocus { kind: 'mcp'; name?: string; mode?: 'json' | 'permissions' | 'connection' }
export type LoadMcpTools = (scope: SourceScope, server: string, owner: SourceScope, signal: AbortSignal) => Promise<WorkflowToolSource | undefined>;
export type McpFieldBuffers = Partial<Record<'args' | 'env' | 'headers', string>>;
