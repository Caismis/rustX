/** Normal Vite carrier, with an owner IPC handshake instead of log scraping. */
import { createServer } from 'vite';
import { readFileSync } from 'node:fs';
import { appServerUpgrade } from '../host/app-server-proxy.ts';
import { browserAuth, type WebBootstrapConfig } from '../host/browser-auth.ts';

function webPort(): number {
  const raw = process.env.RUSTX_WEB_PORT;
  if (raw === undefined || !/^\d+$/.test(raw) || Number(raw) > 65535) throw new Error('RUSTX_WEB_PORT must be an integer 0..65535');
  return Number(raw);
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
const server = await createServer({ plugins: [{ name: 'local-browser-auth', enforce: 'pre', configureServer(server) { server.middlewares.use(auth); server.httpServer?.on('upgrade', appServerUpgrade(bootstrap.appServerEndpoint)); } }], server: { host: '127.0.0.1', port, strictPort: true } });
try {
  if (!stopping) {
    try {
      await server.listen();
    } catch (error) {
      const match = error instanceof Error ? /^Port (\d+) is already in use$/.exec(error.message) : null;
      if (!match) throw error;
      if (process.connected) await new Promise<void>(resolve => process.send!({ addressInUse: Number(match[1]) }, undefined, undefined, () => resolve()));
      process.exitCode = 1;
      requestStop();
    }
    if (!stopping && process.connected) process.send({ ready: server.resolvedUrls?.local[0] });
  }
  await stopped;
} finally {
  await server.close();
  if (process.connected) process.disconnect();
}
