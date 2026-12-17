import { expect, it } from 'vitest';
import { formatArguments, parseArguments, validReference } from '../src/app/resources/mcp/form-values';

it('round trips argv without losing spaces, empty arguments, quotes or literal variables', () => {
  const args = ['-y', 'server', '--directory', '/a directory/with spaces', '', '$TOKEN', '"quoted"', "it's", 'C:\\MCP\\server.py', '*'];
  expect(parseArguments(formatArguments(args))).toEqual(args);
  expect(parseArguments('-y server --directory "/a b"')).toEqual(['-y','server','--directory','/a b']);
});
it('never interprets shell syntax or expands browser environment variables', () => {
  for (const value of ['$TOKEN','${TOKEN}','server && other','server # ignored']) expect(() => parseArguments(value)).toThrow();
  expect(parseArguments('*.js')).toEqual(['*.js']);
});
it('accepts environment references only', () => {
  expect(validReference('$TOKEN')).toBe(true);
  for (const text of ['', 'literal', '$1', '$TOKEN extra']) expect(validReference(text)).toBe(false);
});
