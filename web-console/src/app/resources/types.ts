import type { PluginSourceId, SourceScope } from '../../../../protocol/app-server/v90';

export type ResourceModule = 'subagents' | 'mcp' | 'skills' | 'hooks' | 'plugins';
export interface PluginFocus { scope: SourceScope; binding: string; source?: PluginSourceId; workspaceId?: string }
export interface McpFocus { kind: 'mcp'; name?: string; mode?: 'json' | 'permissions' | 'connection' }
export type McpFieldBuffers = Partial<Record<'args' | 'env' | 'headers', string>>;
