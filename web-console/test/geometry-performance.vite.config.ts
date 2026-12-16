import config from '../vite.config.ts';
import { fileURLToPath } from 'node:url';

export default {
  ...config,
  build: {
    target: 'esnext', outDir: 'dist/geometry-performance', emptyOutDir: true,
    rollupOptions: { input: {
      geometry: fileURLToPath(new URL('./fixtures/geometry.html', import.meta.url)),
      foundation: fileURLToPath(new URL('./fixtures/foundation.html', import.meta.url)),
    } },
  },
};
