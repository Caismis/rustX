import { pdfAssets } from './scripts/pdf-assets.ts';
import { readFileSync, writeFileSync } from 'node:fs';
import { startLocalWorkspaceHost } from './host/workspaces.ts';
import { workspaceHandler } from './host/http.ts';
import { relative } from 'node:path';
import { normalizePath, send, type Plugin } from 'vite';
import { defineConfig } from 'vitest/config';
import react from '@vitejs/plugin-react';
import tailwindcss from '@tailwindcss/vite';
import { fileURLToPath } from 'node:url';
import geometryRuntime from './geometry-runtime.json' with { type: 'json' };
const host = process.env.RUSTX_WORKSPACE_HOST_CONFIG ? await startLocalWorkspaceHost(JSON.parse(readFileSync(process.env.RUSTX_WORKSPACE_HOST_CONFIG, 'utf8'))) : undefined;
const authorityFile = process.env.RUSTX_VERIFY_HOST_AUTHORITY_FILE;
if (host && authorityFile) {
  const { authorityId } = await host.listWorkspaces();
  writeFileSync(authorityFile, authorityId, { flag: 'wx', mode: 0o600 });
}
const pdfWorker: Plugin = {
  name: 'pdf-worker',
  configureServer(server) {
    const file = fileURLToPath(import.meta.resolve('pdfjs-dist/build/pdf.worker.min.mjs'));
    const url = '/' + normalizePath(relative(server.config.root, file));
    server.middlewares.use((request, response, next) => {
      if (request.url !== url || request.method !== 'GET') return next();
      send(request, response, readFileSync(file), 'text/javascript', {});
    });
  },
};

export default defineConfig({
  cacheDir: `node_modules/.vite/cad-${geometryRuntime.assets['occt-import-js.js'].sha256.slice(0, 12)}-${geometryRuntime.assets['occt-import-js.wasm'].sha256.slice(0, 12)}`,
  define: { __RUSTX_PDFJS_ASSETS__: JSON.stringify(pdfAssets()) },
  plugins: [react(), tailwindcss(), pdfWorker, { name: 'product-host-workspaces', async closeBundle() { await host?.close(); }, async closePreviewServer() { await host?.close(); }, configureServer(server) { server.middlewares.use(workspaceHandler(host));  }, configurePreviewServer(server) { server.middlewares.use(workspaceHandler(host));  } }],
  // TanStack Form core always constructs a devtools event client that
  // broadcasts and queues complete form state, secret field values included.
  // It is replaced by an inert module in the bundle and in tests alike; see
  // src/app/settings/forms/inert-devtools-event-client.ts.
  resolve: { alias: [
    { find: /^@tanstack\/devtools-event-client$/, replacement: fileURLToPath(new URL('./src/app/settings/forms/inert-devtools-event-client.ts', import.meta.url)) },
    { find: /^@\//, replacement: `${fileURLToPath(new URL('./src', import.meta.url))}/` },
  ] },
  optimizeDeps: { include: ['@fortune-sheet/react', '@fortune-sheet/core', 'exceljs', 'papaparse', 'fast-xml-parser', 'fflate', 'crc-32', 'saxes', 'yaml', 'three', 'three/addons/loaders/GLTFLoader.js', 'three/addons/loaders/STLLoader.js', 'three/addons/controls/OrbitControls.js', 'three/addons/utils/BufferGeometryUtils.js', 'meshoptimizer/simplifier', 'occt-import-js', 'robust-predicates'] },
  server: { host: '127.0.0.1', strictPort: true },
  test: {
    setupFiles: ['./test/setup.ts'], include: ['test/**/*.test.ts', 'test/**/*.test.tsx'], environment: 'jsdom', restoreMocks: true,
    // The whole form chain is transformed by Vite rather than loaded by Node
    // directly, so the replacement above applies to the tested code exactly as
    // it does to the production bundle. Inlining only form core is not enough:
    // an externalized @tanstack/react-form, once cached natively by a worker,
    // would import form core — and the real client — outside Vite.
    server: { deps: { inline: ['@tanstack/react-form', '@tanstack/form-core', '@tanstack/react-store', '@tanstack/store'] } },
  },
});
