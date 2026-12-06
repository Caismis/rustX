import type { PluginSourceId, SourceScope, WorkflowToolSource } from '../../../../protocol/app-server/v87';

export type ResourceModule = 'subagents' | 'mcp' | 'skills' | 'hooks' | 'plugins';
export interface PluginFocus { scope: SourceScope; binding: string; source?: PluginSourceId; workspaceId?: string }
export interface McpFocus { kind: 'mcp'; name?: string; mode?: 'json' | 'permissions' | 'connection' }
export type LoadMcpTools = (scope: SourceScope, server: string, owner: SourceScope, signal: AbortSignal) => Promise<WorkflowToolSource | undefined>;
export type McpFieldBuffers = Partial<Record<'args' | 'env' | 'headers', string>>;
