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
