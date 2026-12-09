// @vitest-environment node
import { afterEach, expect, it, vi } from 'vitest';
import { randomUuid } from '../../protocol/app-server/random.ts';

afterEach(() => vi.unstubAllGlobals());

it('mints RFC 4122 v4 UUIDs without crypto.randomUUID, which needs a secure context', () => {
  // A plaintext LAN origin exposes getRandomValues but not randomUUID or subtle.
  const random = crypto.getRandomValues.bind(crypto);
  vi.stubGlobal('crypto', { getRandomValues: random });
  const values = Array.from({ length: 64 }, () => randomUuid());
  expect(values.every(value => /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(value))).toBe(true);
  expect(new Set(values).size).toBe(values.length);
});
