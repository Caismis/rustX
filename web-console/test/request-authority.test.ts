// @vitest-environment node
import { describe, expect, it } from 'vitest';
import { requestAuthority } from '../host/request-authority.ts';

describe('requestAuthority', () => {
  it('accepts the exact IP literal of the socket with any port', () => {
    expect(requestAuthority('127.0.0.1:7217', undefined, '127.0.0.1')).toBe('127.0.0.1:7217');
    expect(requestAuthority('127.0.0.1:8000', 'http://127.0.0.1:8000', '127.0.0.1')).toBe('127.0.0.1:8000');
    expect(requestAuthority('192.168.1.5:7217', undefined, '192.168.1.5')).toBe('192.168.1.5:7217');
    expect(requestAuthority('192.168.1.5', undefined, '192.168.1.5')).toBe('192.168.1.5');
  });

  it('accepts IPv6 literals with and without brackets in the socket address', () => {
    expect(requestAuthority('[::1]:7217', 'http://[::1]:7217', '::1')).toBe('[::1]:7217');
    expect(requestAuthority('[2001:db8::1]:7217', undefined, '2001:db8::1')).toBe('[2001:db8::1]:7217');
  });

  it('normalizes IPv4-mapped socket addresses', () => {
    expect(requestAuthority('127.0.0.1:7217', undefined, '::ffff:127.0.0.1')).toBe('127.0.0.1:7217');
    expect(requestAuthority('192.168.1.5:7217', undefined, '::ffff:192.168.1.5')).toBe('192.168.1.5:7217');
    expect(requestAuthority('localhost:7217', undefined, '::ffff:127.0.0.1')).toBe('localhost:7217');
  });

  it('accepts localhost and loopback aliases only on a loopback socket', () => {
    for (const host of ['localhost:7217', '127.0.0.1:7217', '[::1]:7217']) {
      expect(requestAuthority(host, undefined, '127.0.0.1'), host).toBe(host);
    }
    expect(requestAuthority('localhost:7217', undefined, '192.168.1.5')).toBeUndefined();
    expect(requestAuthority('127.0.0.1:7217', undefined, '192.168.1.5')).toBeUndefined();
    expect(requestAuthority('[::1]:7217', undefined, '192.168.1.5')).toBeUndefined();
  });

  it('rejects DNS names and other IP literals', () => {
    for (const host of ['evil.example:7217', 'app.internal', '192.168.1.6:7217', '[2001:db8::2]:7217', '999.1.1.1:7217', '::1:7217']) {
      expect(requestAuthority(host, undefined, '192.168.1.5'), host).toBeUndefined();
    }
  });

  it('canonicalizes the Host with the URL parser, including mapped and expanded IPv6', () => {
    expect(requestAuthority('[0:0:0:0:0:0:0:1]:7217', undefined, '::1')).toBe('[::1]:7217');
    expect(requestAuthority('[::ffff:127.0.0.1]:7217', undefined, '127.0.0.1')).toBe('127.0.0.1:7217');
    expect(requestAuthority('127.0.0.1:80', undefined, '127.0.0.1')).toBe('127.0.0.1');
    expect(requestAuthority('127.0.0.1:80', 'http://127.0.0.1', '127.0.0.1')).toBe('127.0.0.1');
  });

  it('rejects bracketed IPv4 and Host values the URL parser would reinterpret as a path or userinfo', () => {
    for (const host of ['[127.0.0.1]:7217', 'user@127.0.0.1:7217', '127.0.0.1:7217/path', '127.0.0.1:7217?x', '127.0.0.1:7217#x']) {
      expect(requestAuthority(host, undefined, '127.0.0.1'), host).toBeUndefined();
    }
  });

  it('accepts http and https Origins that name the Host authority', () => {
    expect(requestAuthority('192.168.1.5:7217', 'http://192.168.1.5:7217', '192.168.1.5')).toBe('192.168.1.5:7217');
    expect(requestAuthority('192.168.1.5:7217', 'https://192.168.1.5:7217', '192.168.1.5')).toBe('192.168.1.5:7217');
    expect(requestAuthority('192.168.1.5:443', 'https://192.168.1.5', '192.168.1.5')).toBe('192.168.1.5:443');
    expect(requestAuthority('192.168.1.5', 'https://192.168.1.5', '192.168.1.5')).toBe('192.168.1.5');
    expect(requestAuthority('192.168.1.5', 'https://192.168.1.5:443', '192.168.1.5')).toBe('192.168.1.5');
    expect(requestAuthority('[::1]:7217', 'https://[::1]:7217', '::1')).toBe('[::1]:7217');
  });

  it('rejects Origins for another host, port or scheme, and a missing Origin on upgrades', () => {
    expect(requestAuthority('127.0.0.1:7217', 'http://127.0.0.1:7218', '127.0.0.1')).toBeUndefined();
    expect(requestAuthority('127.0.0.1:7217', 'https://127.0.0.1:7218', '127.0.0.1')).toBeUndefined();
    expect(requestAuthority('127.0.0.1:7217', 'http://127.0.0.2:7217', '127.0.0.1')).toBeUndefined();
    expect(requestAuthority('127.0.0.1:7217', 'ftp://127.0.0.1:7217', '127.0.0.1')).toBeUndefined();
    expect(requestAuthority('127.0.0.1', 'https://127.0.0.1:8443', '127.0.0.1')).toBeUndefined();
    expect(requestAuthority('127.0.0.1:7217', 'null', '127.0.0.1')).toBeUndefined();
        expect(requestAuthority('127.0.0.1:7217', undefined, '127.0.0.1', true)).toBeUndefined();
    expect(requestAuthority('127.0.0.1:7217', 'https://127.0.0.1:7217', '127.0.0.1', true)).toBe('127.0.0.1:7217');
  });

  it('rejects malformed Host values and absent input', () => {
    for (const host of [undefined, '', '127.0.0.1:', '127.0.0.1:abc', '127.0.0.1:65536', '[::1', '[::1]x']) {
      expect(requestAuthority(host, undefined, '127.0.0.1'), String(host)).toBeUndefined();
    }
    expect(requestAuthority('127.0.0.1:7217', undefined, undefined)).toBeUndefined();
  });
});
