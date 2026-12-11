import { afterEach, expect, it, vi } from 'vitest';
import { carrierFetch } from '../src/carrier/http';
import { WorkspaceHostError } from '../shared/workspaces/host';
import { HttpWorkspaceHost } from '../src/workspaces/http-host';
import { BROWSER_SESSION_HEADER, BROWSER_SESSION_STORAGE } from '../shared/browser-session';
afterEach(() => { sessionStorage.clear(); vi.unstubAllGlobals(); });
it('proof goes only to same-origin bootstrap/Host calls, never redirects or external bases', async () => {
  const proof = 'P'.repeat(43); sessionStorage.setItem(BROWSER_SESSION_STORAGE, proof);
  const fetcher = vi.fn(async () => new Response('{}')); vi.stubGlobal('fetch', fetcher);
  await carrierFetch('/__rustx/bootstrap'); await new HttpWorkspaceHost().listWorkspaces();
  expect((fetcher.mock.calls as unknown as [string, RequestInit][]).map(([url]) => new URL(url).origin)).toEqual([location.origin, location.origin]);
  for (const [, init] of fetcher.mock.calls as unknown as [string, RequestInit][]) {
    expect(new Headers(init.headers).get(BROWSER_SESSION_HEADER)).toBe(proof);
    expect(init).toMatchObject({ credentials: 'omit', redirect: 'error', cache: 'no-store' });
  }
  expect(() => carrierFetch('http://127.0.0.1:9/__rustx/bootstrap')).toThrow('same-origin');
  await expect(new HttpWorkspaceHost('http://127.0.0.1:9/product-host').listWorkspaces()).rejects.toThrow('same-origin');
  expect(() => carrierFetch('/public')).toThrow('same-origin'); expect(fetcher).toHaveBeenCalledTimes(2);
});

it('browser decoding retains shared Host error identity, native kinds and uncertain outcomes', async () => {
  const host = new HttpWorkspaceHost();
  for (const [failure, kind, uncertain] of [
    [{ message: 'Workspace Host authority replaced', kind: 'authority_replaced' }, 'authority_replaced', false],
    [{ nativeError: { message: 'Revision changed', data: { kind: 'source_conflict' } } }, 'source_conflict', false],
    [{ message: 'Connection lost', uncertain: true }, undefined, true],
  ] as const) {
    vi.stubGlobal('fetch', vi.fn(async () => new Response(JSON.stringify(failure), { status: 400 })));
    await expect(host.classifyLocations(['/workspace'], 'ws://localhost/', 'old-host')).rejects.toSatisfy((error: unknown) =>
      error instanceof WorkspaceHostError && error.kind === kind && error.uncertain === uncertain);
  }
});

it('a carrier authentication refusal surfaces reopen guidance instead of a JSON parse failure', async () => {
  vi.stubGlobal('fetch', vi.fn(async () => new Response('rustX browser authentication required. Reopen the startup URL.', { status: 401, headers: { 'Content-Type': 'text/plain' } })));
  await expect(new HttpWorkspaceHost().listWorkspaces()).rejects.toSatisfy((error: unknown) =>
    error instanceof WorkspaceHostError && error.kind === 'browser_authentication_required' && error.message.includes('Reopen the startup URL'));
});

it('browser classification validates results and forwards cancellation', async () => {
  const controller = new AbortController();
  const fetcher = vi.fn(async () => new Response(JSON.stringify([{ authorized: false, reason: 'unavailable' }])));
  vi.stubGlobal('fetch', fetcher);
  await expect(new HttpWorkspaceHost().classifyLocations(['/workspace'], 'ws://localhost/', 'host', controller.signal)).resolves.toEqual([{ authorized: false, reason: 'unavailable' }]);
  expect((fetcher.mock.calls as unknown as [string, RequestInit][])[0][1].signal).toBe(controller.signal);
  vi.stubGlobal('fetch', vi.fn(async () => new Response(JSON.stringify([{ authorized: false }]))));
  await expect(new HttpWorkspaceHost().classifyLocations(['/workspace'], 'ws://localhost/')).rejects.toThrow('Invalid Workspace classification');
});

it('reports a lost workspace removal acknowledgement without replaying the request', async () => {
  const fetcher = vi.fn(async () => { throw new TypeError('Network connection lost'); });
  vi.stubGlobal('fetch', fetcher);
  await expect(new HttpWorkspaceHost().removeWorkspace({ authorityId: 'host', endpoint: 'ws://localhost/' }, 'W'))
    .rejects.toMatchObject({ uncertain: true });
  expect(fetcher).toHaveBeenCalledTimes(1);
});

it('every browser metadata request carries its captured scope and preserves definite refusal', async () => {
  const scope = { authorityId: 'host-A', endpoint: 'ws://localhost/' }, host = new HttpWorkspaceHost();
  const fetcher = vi.fn(async () => new Response('null')); vi.stubGlobal('fetch', fetcher);
  await host.registerClientWorkspace(scope, '/workspace'); await host.renameWorkspace(scope, 'W', 'renamed');
  await host.reorderWorkspace(scope, 'W', 'next'); await host.removeWorkspace(scope, 'W');
  expect((fetcher.mock.calls as unknown as [string, RequestInit][]).map(([url, init]) => [new URL(url).pathname, JSON.parse(String(init.body))])).toEqual([
    ['/product-host/register-workspace', { scope, path: '/workspace' }], ['/product-host/rename', { scope, id: 'W', displayName: 'renamed' }],
    ['/product-host/reorder', { scope, id: 'W', before: 'next' }], ['/product-host/remove', { scope, id: 'W' }],
  ]);
  vi.stubGlobal('fetch', vi.fn(async () => new Response(JSON.stringify({ message: 'Workspace Host authority replaced', kind: 'authority_replaced' }), { status: 400 })));
  await expect(host.removeWorkspace(scope, 'W')).rejects.toMatchObject({ kind: 'authority_replaced', uncertain: false });
});
