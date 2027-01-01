import type { McpWrite, SourceScope } from '../../../../../protocol/app-server/v109';
import parse from 'shell-quote/parse.js';
import quote from 'shell-quote/quote.js';

export const formatArguments = (args: string[] = []) => quote(args);
/** Presentation only: native receives argv, never a shell command. */
export function parseArguments(text: string): string[] {
  const args = parse(text, () => { throw new Error('Quote literal variables'); })
    .map(arg => typeof arg !== 'string' && 'op' in arg && arg.op === 'glob' ? arg.pattern : arg);
  if (!args.every((arg): arg is string => typeof arg === 'string')) throw new Error('Quote literal shell syntax');
  return args;
}
export const validReference = (value: string) => /^\$[A-Za-z_][A-Za-z0-9_]*$/.test(value);

export const validBearerToken = (value: string) => /^[!-~]{1,16384}$/.test(value);

export const authConflict = (value: McpWrite) => !!value.definition.auth &&
  [...Object.keys(value.definition.headers ?? {}), ...Object.keys(value.definition.sensitive_headers ?? {}), ...value.retained_headers ?? []]
    .some(name => /^(authorization|host)$/i.test(name));

export function validAuth(value: McpWrite, scope?: SourceScope) {
  const {auth, url} = value.definition;
  if (!auth) return true;
  if (!url || authConflict(value)) return false;
  if (auth.kind === 'bearer') return validReference(auth.token);
  if (auth.kind === 'stored_bearer' && value.bearer_token != null && !validBearerToken(value.bearer_token)) return false;
  if (url.includes('$') || url.includes('#') || !URL.canParse(url)) return false;
  const address = new URL(url);
  return (auth.kind === 'oauth' || auth.kind === 'stored_bearer') && !address.username && !address.password
    && (address.protocol === 'https:' || (scope !== 'workspace' && scope !== 'session' && address.protocol === 'http:' && address.hostname === '127.0.0.1'))
    && /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i.test(auth.grant);
}
