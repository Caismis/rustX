/** Normal Vite carrier, with an owner IPC handshake instead of log scraping. */
import { createServer } from 'vite';
import { isIP } from 'node:net';
import { readFileSync } from 'node:fs';
import { appServerArchive, appServerUpgrade } from '../host/app-server-proxy.ts';
import { browserAuth, type WebBootstrapConfig } from '../host/browser-auth.ts';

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

if (!process.send) throw new Error('Use pnpm --dir dev web to start the owned carrier');
let stopping = false;
let requestStop!: () => void;
const stopped = new Promise<void>(resolve => { requestStop = () => { stopping = true; resolve(); }; });
process.on('message', message => {
  if (typeof message === 'object' && message !== null && 'stop' in message && message.stop === true) requestStop();
});
process.on('disconnect', requestStop);
process.on('SIGINT', requestStop);
process.on('SIGTERM', requestStop);
const bootstrap: WebBootstrapConfig = JSON.parse(readFileSync(process.env.RUSTX_WEB_BOOTSTRAP_CONFIG!, 'utf8'));
const auth = browserAuth(bootstrap);
const port = webPort();
const host = webHost();
const server = await createServer({ plugins: [{ name: 'local-browser-auth', enforce: 'pre', configureServer(server) { server.middlewares.use(auth); server.middlewares.use(appServerArchive(bootstrap.appServerEndpoint)); server.httpServer?.on('upgrade', appServerUpgrade(bootstrap.appServerEndpoint)); } }], server: { host, port, strictPort: true } });
try {
  if (!stopping) {
    try {
      await server.listen();
    } catch (error) {
      const match = error instanceof Error ? /^Port (\d+) is already in use$/.exec(error.message) : null;
      if (!match) throw error;
      if (process.connected) await new Promise<void>(resolve => process.send!({ addressInUse: Number(match[1]), host }, undefined, undefined, () => resolve()));
      process.exitCode = 1;
      requestStop();
    }
    if (!stopping && process.connected) {
      const address = server.httpServer?.address();
      if (!address || typeof address === 'string') throw new Error('Vite has no TCP address');
      process.send({ ready: `http://${readyHost(host)}:${address.port}/` });
    }
  }
  await stopped;
} finally {
  await server.close();
  if (process.connected) process.disconnect();
}
