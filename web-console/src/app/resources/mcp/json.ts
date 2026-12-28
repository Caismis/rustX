import { validAuth, validReference } from './form-values';
import type { McpWrite } from '../../../../../protocol/app-server/v106';
const record = (value: unknown): value is Record<string, unknown> => !!value && typeof value === 'object' && !Array.isArray(value);
const PERMISSION_VALUES = new Set(['default', 'allow', 'ask', 'deny']);

function parseResourcePermissions(value: unknown, label: string): void {
  if (!record(value)) throw new Error(`${label} must be an object`);
  for (const mode of ['plan', 'automatic', 'full_access'] as const) {
    if (!Object.hasOwn(value, mode)) throw new Error(`${label} must include plan, automatic, and full_access`);
    if (!PERMISSION_VALUES.has(value[mode] as string)) {
      throw new Error('permission values must be default, allow, ask, or deny');
    }
  }
  for (const key of Object.keys(value)) if (!['plan', 'automatic', 'full_access'].includes(key)) throw new Error('Unsupported field');
}

/** Import only native-supported fields. Never silently drop foreign options. */
export function parseMcpJson(text: string): Record<string, McpWrite> {
  let parsed: unknown;
  try { parsed = JSON.parse(text); } catch { throw new Error('Invalid JSON'); }
  if (!record(parsed)) throw new Error('Expected a JSON object');
  if (record(parsed.mcpServers) && Object.keys(parsed).some(key => key !== 'mcpServers')) throw new Error('Unsupported field');
  const direct = ['type','command','url','definition'].some(key => Object.hasOwn(parsed, key) && !record(parsed[key]));
  const servers = record(parsed.mcpServers) ? parsed.mcpServers : direct || record(parsed.definition) ? { '': parsed } : parsed;
  const result: Record<string, McpWrite> = Object.create(null);
  for (const [name, input] of Object.entries(servers)) {
    if (!record(input)) throw new Error('Expected a server object');
    if (record(input.definition)) for (const key of Object.keys(input)) if (!['definition','retained_env','retained_headers'].includes(key)) throw new Error('Unsupported field');
    const definition = record(input.definition) ? input.definition : input;
    for (const key of ['env', 'headers']) if (definition[key] != null && (!record(definition[key]) || Object.keys(definition[key]).length)) throw new Error('Literal credentials are not supported; use environment references');
    if (definition.description != null && typeof definition.description !== 'string') throw new Error('description must be a string');
    const keys = ['inherit','auth','description','type','url','command','args','cwd','env','headers','sensitive_env','sensitive_headers','permissions','tools','selection','resources','paused'];
    for (const key of Object.keys(definition)) if (!keys.includes(key)) throw new Error('Unsupported field');
    for (const key of ['inherit', 'paused', 'resources']) {
      if (definition[key] !== undefined && typeof definition[key] !== 'boolean') throw new Error('Expected a boolean');
    }
    // The transport editor only accepts owned services. Workspace restrictions have no transport.
    if (definition.inherit) throw new Error('Unsupported field');
    const selection = definition.selection;
    if (selection !== undefined && (!Array.isArray(selection) || !selection.every(name => typeof name === 'string' && name.trim())
      || new Set(selection).size !== selection.length)) throw new Error('Expected distinct tool names');
    if (definition.permissions != null) parseResourcePermissions(definition.permissions, 'permissions');
    if (definition.tools != null) {
      if (!record(definition.tools)) throw new Error('tools must be an object');
      for (const tool of Object.values(definition.tools)) {
        if (!record(tool)) throw new Error('each tool must be an object');
        for (const key of Object.keys(tool)) if (key !== 'permissions') throw new Error('Unsupported field');
        if (tool.permissions != null) parseResourcePermissions(tool.permissions, 'tool permissions');
      }
    }
    if (definition.type != null && definition.type !== 'http' && definition.type !== 'stdio') throw new Error('Unsupported transport');
    const http = definition.type === 'http' || (definition.type == null && definition.url != null);
    if (http) {
      if (typeof definition.url !== 'string' || !/^https?:\/\//.test(definition.url)) throw new Error('Expected an HTTP(S) URL');
      if (definition.command != null) throw new Error('HTTP configuration cannot include command');
    } else if (typeof definition.command !== 'string' || !definition.command.trim()) throw new Error('Expected a command');
    if (definition.args !== undefined && (!Array.isArray(definition.args) || !definition.args.every(value => typeof value === 'string'))) throw new Error('args must be an array of strings');
    if (definition.cwd != null && typeof definition.cwd !== 'string') throw new Error('cwd must be a string');
    for (const key of ['env','headers']) if (definition[key] !== undefined && (!record(definition[key]) || !Object.values(definition[key]).every(value => typeof value === 'string'))) throw new Error(`${key} must contain string values`);
    for (const key of ['sensitive_env','sensitive_headers']) if (definition[key] != null && (!record(definition[key]) || !Object.values(definition[key]).every(value => typeof value === 'string' && validReference(value)))) throw new Error('Expected environment variable references');
    for (const key of ['retained_env','retained_headers']) if (record(input.definition) && input[key] !== undefined && (!Array.isArray(input[key]) || !(input[key] as unknown[]).every(value => typeof value === 'string'))) throw new Error(`${key} must be an array of strings`);
    if (definition.auth != null) {
      const auth = definition.auth;
      if (!http || !record(auth) || Object.keys(auth).length !== 2 ||
        !(auth.kind === 'bearer' && typeof auth.token === 'string' || auth.kind === 'oauth' && typeof auth.grant === 'string') ||
        !validAuth({ definition: definition as McpWrite['definition'], retained_headers: input.retained_headers as string[] | undefined })) throw new Error('Invalid HTTP authentication');
    }
    result[name] = { definition: definition as McpWrite['definition'], ...(record(input.definition) ? {retained_env:input.retained_env as string[] | undefined,retained_headers:input.retained_headers as string[] | undefined} : {}) };
  }
  if (!Object.keys(result).length) throw new Error('No MCP servers found');
  return result;
}

/** Named configuration for the editor; private native retention metadata stays inside the transaction. */
export function formatMcpJson(name: string, value: McpWrite): string {
  return JSON.stringify({[name || 'my-mcp-server']: value.definition}, null, 2);
}
