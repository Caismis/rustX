import type { PluginSourceId, SourceScope } from '../../../../protocol/app-server/v104';

export type ResourceModule = 'subagents' | 'python' | 'mcp' | 'skills' | 'hooks' | 'plugins';
export interface PluginFocus { scope: SourceScope; binding: string; source?: PluginSourceId; workspaceId?: string }
export interface McpFocus { kind: 'mcp'; name?: string; mode?: 'json' | 'permissions' | 'connection' }
export type McpFieldBuffers = { args?: string; env?: [string, string][]; headers?: [string, string][] };
export type McpValidity = <K extends keyof McpFieldBuffers>(field: K, invalid?: McpFieldBuffers[K]) => void;
