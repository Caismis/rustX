import type { SourceScope, WorkflowToolSource } from '../../../../protocol/app-server/v83';

export type ResourceModule = 'subagents' | 'mcp' | 'skills';
export interface McpFocus { kind: 'mcp'; name?: string; mode?: 'json' | 'permissions' | 'connection' }
export type LoadMcpTools = (scope: SourceScope, server: string, owner: SourceScope, signal: AbortSignal) => Promise<WorkflowToolSource | undefined>;
export type McpFieldBuffers = Partial<Record<'args' | 'env' | 'headers', string>>;
