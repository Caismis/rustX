import { expect, it } from 'vitest';
import { formatArguments, parseArguments, validAuth, validReference } from '../src/app/resources/mcp/form-values';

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

it('binds OAuth to a fixed URL and keeps the loopback exception local', () => {
  const auth = {kind: 'oauth' as const, grant: '41cfeff8-6113-41d6-8fed-01dd066d9024'};
  const entry = (url: string) => ({definition: {url, auth}});
  for (const url of ['https://example.org/$TENANT', 'http://example.org', 'https://u:p@example.org', 'https://example.org/#key']) {
    expect(validAuth(entry(url))).toBe(false);
  }
  expect(validAuth(entry('http://127.0.0.1:3000/mcp'), 'user')).toBe(true);
  expect(validAuth(entry('http://127.0.0.1:3000/mcp'), 'workspace')).toBe(false);
  expect(validAuth(entry('https://docs.example.org/mcp'), 'workspace')).toBe(true);
  expect(validAuth({...entry('https://docs.example.org/mcp'), retained_headers:['Authorization']})).toBe(false);
});

it('accepts direct tokens only for fixed secure endpoints and rejects header conflicts', () => {
  const auth = {kind:'stored_bearer' as const, grant:'41cfeff8-6113-41d6-8fed-01dd066d9024'};
  const definition = {url:'https://example.org/mcp', auth};
  const value = {definition, bearer_token:'sample-token.123=='};
  expect(validAuth(value, 'workspace')).toBe(true);
  expect(validAuth({definition}, 'workspace')).toBe(true);
  expect(validAuth({...value, retained_headers:['Authorization']})).toBe(false);
  expect(validAuth({...value, definition:{...definition, url:'http://example.org/mcp'}})).toBe(false);
  for (const bearer_token of ['', 'Bearer sample', 'a\nb', 'a'.repeat(16385)]) {
    expect(validAuth({...value, bearer_token})).toBe(false);
  }
});
