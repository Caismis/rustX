import { createServer } from 'node:http';
import type { Page, Request, Route } from '@playwright/test';
import { startLocalWorkspaceHost, type LocalHostConfig } from '../../host/workspaces.ts';
import { workspaceHandler } from '../../host/http.ts';
import type { DesktopAdapter } from '../../host/desktop.ts';
export async function startWorkspaceHost(config: LocalHostConfig, desktop?: DesktopAdapter) {
  const host = await startLocalWorkspaceHost(config, desktop);
  const handler = workspaceHandler(host);
  const server = createServer((request, response) => {
    // This fixture is the reverse-proxy hop for the streaming route below.
    // Chromium preserves its original Origin when Playwright rewrites the URL;
    // mirror the buffered Node proxy's Origin removal without changing the
    // production Host's same-origin check.
    if (request.url?.endsWith('/file-observe-events')) {
      const origin = request.headers.origin;
      const allowed = [process.env.RUSTX_E2E_PREVIEW_PORT ?? '5173', process.env.RUSTX_E2E_FIXTURE_PORT ?? '5174'].some(port => origin === `http://127.0.0.1:${port}`);
      if (allowed) { response.setHeader('Access-Control-Allow-Origin', origin!); response.setHeader('Access-Control-Expose-Headers', 'X-Rustx-Observation-Channel'); delete request.headers.origin; }
    }
    void handler(request, response);
  });
  await new Promise<void>(resolve => server.listen(0, '127.0.0.1', resolve));
  const address = server.address();
  if (!address || typeof address === 'string') throw new Error('Host address missing');
  return { host, url: `http://127.0.0.1:${address.port}`, stop: async () => {
    await Promise.all([host.close(), !server.listening ? Promise.resolve() : new Promise<void>((resolve, reject) => server.close(error => error ? reject(error) : resolve()))]);
  } };
}
export type WorkspaceHostResponse = { status: number; headers: Record<string, string>; body: Buffer };
type RouteProxy = { retiring: boolean; pending: Set<Promise<void>> };
const proxies = new WeakMap<Page, RouteProxy>();
const liveProxies = new Set<RouteProxy>();

/** Keep interception installed until every Node callback has delivered its reply.
 * Playwright 1.63 can update empty patterns after the first callback completes
 * inside unrouteAll(wait), continuing other intercepted requests prematurely. */
export async function drainWorkspaceHostRoutes(page: Page) {
  const proxy = proxies.get(page); if (!proxy) return;
  proxy.retiring = true;
  const failures: unknown[] = [];
  while (proxy.pending.size) {
    const settled = await Promise.allSettled([...proxy.pending]);
    for (const result of settled) if (result.status === 'rejected') failures.push(result.reason);
  }
  proxies.delete(page);
  liveProxies.delete(proxy);
  if (failures.length) throw failures[0];
}

/** Retire every live proxy before the fixture's Product Host closes, so an
 * in-flight forward finishes against a listening server instead of racing the
 * shutdown with a refused connection. */
export async function drainAllWorkspaceHostRoutes() {
  const failures: unknown[] = [];
  for (const proxy of liveProxies) {
    proxy.retiring = true;
    while (proxy.pending.size) {
      const settled = await Promise.allSettled([...proxy.pending]);
      for (const result of settled) if (result.status === 'rejected') failures.push(result.reason);
    }
  }
  liveProxies.clear();
  if (failures.length) throw failures[0];
}

/** Same-origin deployment proxy to the actual isolated Node Product Host fixture. */
export async function routeWorkspaceHost(page: Page, fixture: { workspaceHostUrl: string }, writeGate?: { before: () => Promise<void>; observed: () => Promise<void> }, observeResponse?: (request: Request, response: WorkspaceHostResponse) => void | Promise<void>) {
  const proxy = { retiring: false, pending: new Set<Promise<void>>() }; proxies.set(page, proxy); liveProxies.add(proxy);
  const forward = async (route: Route) => {
    if (proxy.retiring) { await route.fulfill({ status: 503, body: 'Fixture proxy retired' }); return; }
    // Observation is an open NDJSON response. Preserve its streaming transport;
    // buffering route.fulfill would withhold readiness until the watch closes.
    if (route.request().url().endsWith('/file-observe-events')) {
      await route.continue({ url: `${fixture.workspaceHostUrl}/product-host/file-observe-events` }); return;
    }
    const write = route.request().url().endsWith('/configuration') && route.request().postDataJSON()?.operation?.kind === 'write';
    if (write) await writeGate?.before();
    let response: Response;
    try {
      response = await fetch(`${fixture.workspaceHostUrl}${new URL(route.request().url()).pathname}`, {
        method: 'POST', headers: { 'Content-Type': 'application/json' }, body: route.request().postData(),
      });
    } catch (error) {
      // The fixture's in-process server stops listening only when teardown
      // closes it, so a refused connection is an in-flight request racing
      // shutdown — not a test failure. Answer the route quietly instead of
      // letting a stray 'fetch failed' surface as the test error.
      if ((error as { cause?: NodeJS.ErrnoException }).cause?.code === 'ECONNREFUSED') {
        try { await route.fulfill({ status: 503, body: 'Fixture host closed' }); } catch { /* route already gone */ }
        return;
      }
      throw error;
    }
    if (write) await writeGate?.observed();
    const buffered = { status: response.status, headers: Object.fromEntries(response.headers), body: Buffer.from(await response.arrayBuffer()) };
    // Observe the same terminal bytes delivered below, without retrieving a
    // synthetic response body through Chromium's resource cache.
    await observeResponse?.(route.request(), buffered);
    await route.fulfill(buffered);
  };
  await page.route('**/product-host/*', route => {
    const forwarding = forward(route); proxy.pending.add(forwarding);
    return forwarding.finally(() => { proxy.pending.delete(forwarding); });
  });
}
