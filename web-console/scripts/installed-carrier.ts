/** Serve the built Web console with the same owned Product Host and browser proof. */
import { createReadStream, readdirSync, readFileSync, statSync } from 'node:fs';
import { createServer } from 'node:http';
import { isIP } from 'node:net';
import { extname, join } from 'node:path';
import { pipeline } from 'node:stream/promises';
import { fileURLToPath } from 'node:url';
import { appServerArchive, exclusiveAppServerUpgrade } from '../host/app-server-proxy.ts';
import { browserAuth, type WebBootstrapConfig } from '../host/browser-auth.ts';
import { workspaceHandler } from '../host/http.ts';
import { startLocalWorkspaceHost } from '../host/workspaces.ts';

function webPort(): number {
  const raw = process.env.RUSTX_WEB_PORT;
  if (raw === undefined || !/^\d+$/.test(raw) || Number(raw) > 65535) throw new Error('RUSTX_WEB_PORT must be an integer 0..65535');
  return Number(raw);
}
function webHost(): string {
  const raw = process.env.RUSTX_WEB_HOST;
  if (raw === undefined || isIP(raw) === 0) throw new Error('RUSTX_WEB_HOST must be an IP address');
  return raw;
}
function readyHost(host: string): string {
  if (host === '0.0.0.0') return '127.0.0.1';
  if (host === '::') return '[::1]';
  return isIP(host) === 6 ? `[${host}]` : host;
}
const port = webPort();
const bindHost = webHost();
const contentTypes: Record<string, string> = {
  '.css': 'text/css; charset=utf-8', '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8', '.mjs': 'text/javascript; charset=utf-8', '.json': 'application/json',
  '.png': 'image/png', '.svg': 'image/svg+xml', '.ico': 'image/x-icon', '.webp': 'image/webp',
  '.txt': 'text/plain; charset=utf-8', '.wasm': 'application/wasm', '.woff': 'font/woff', '.woff2': 'font/woff2',
};
const dist = fileURLToPath(new URL('../dist/', import.meta.url));
// Only regular files in the installed dist are served; a request path never reaches an open call.
const assets = new Map(readdirSync(dist, { recursive: true, withFileTypes: true }).filter(entry => entry.isFile()).map(entry => {
  const path = join(entry.parentPath, entry.name);
  const url = '/' + path.slice(dist.length).split('/').map(encodeURIComponent).join('/');
  return [url, { path, length: statSync(path).size, type: contentTypes[extname(entry.name)] ?? 'application/octet-stream' }];
}));
const index = assets.get('/index.html');
if (!index || !process.send) throw new Error('Start the installed Web console with rustx web');
assets.set('/', index);
const bootstrap: WebBootstrapConfig = JSON.parse(readFileSync(process.env.RUSTX_WEB_BOOTSTRAP_CONFIG!, 'utf8'));
const auth = browserAuth(bootstrap);
const host = await startLocalWorkspaceHost(JSON.parse(readFileSync(process.env.RUSTX_WORKSPACE_HOST_CONFIG!, 'utf8')));
const workspaces = workspaceHandler(host);
const archive = appServerArchive(bootstrap.appServerEndpoint);
const server = createServer((request, response) => {
  const fail = () => {
    if (response.headersSent) response.destroy();
    else response.writeHead(500).end();
  };
  try {
    auth(request, response, () => {
      archive(request, response, () => {
        void workspaces(request, response, () => {
          if (request.method !== 'GET' && request.method !== 'HEAD') {
            response.writeHead(405, { Allow: 'GET, HEAD' }).end();
            return;
          }
          const path = new URL(request.url ?? '/', 'http://localhost').pathname;
          const asset = assets.get(path);
          if (!asset) {
            response.writeHead(404).end();
            return;
          }
          response.writeHead(200, { 'Content-Type': asset.type, 'Content-Length': asset.length, 'X-Content-Type-Options': 'nosniff' });
          if (request.method === 'HEAD') response.end();
          else void pipeline(createReadStream(asset.path), response).catch(() => response.destroy());
        }).catch(fail);
      });
    });
  } catch { fail(); }
});
server.on('upgrade', exclusiveAppServerUpgrade(bootstrap.appServerEndpoint));
const controller = new AbortController();
const stopped = new Promise<void>(resolve => controller.signal.addEventListener('abort', () => resolve(), { once: true }));
const stop = () => controller.abort();
process.on('message', message => {
  if (typeof message === 'object' && message !== null && 'stop' in message && message.stop === true) stop();
});
process.on('disconnect', stop);
process.on('SIGINT', stop);
process.on('SIGTERM', stop);
try {
  const listening = new Promise<void>((resolve, reject) => {
    server.once('error', reject);
    server.listen({ host: bindHost, port, signal: controller.signal }, resolve);
  });
  try {
    await Promise.race([listening, stopped]);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== 'EADDRINUSE') throw error;
    if (process.connected) await new Promise<void>(resolve => process.send!({ addressInUse: port, host: bindHost }, undefined, undefined, () => resolve()));
    process.exitCode = 1;
    stop();
  }
  const address = server.address();
  if (address && typeof address !== 'string' && process.connected) process.send({ ready: `http://${readyHost(bindHost)}:${address.port}/` });
  await stopped;
} finally {
  server.closeAllConnections();
  await host.close();
  if (process.connected) process.disconnect();
}
