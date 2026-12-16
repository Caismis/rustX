import config from '../vite.config';
import { fileURLToPath } from 'node:url';
export default { ...config, build: { outDir: fileURLToPath(new URL('../../work/geometry-production/', import.meta.url)), emptyOutDir: true,
  rollupOptions: { input: fileURLToPath(new URL('./fixtures/geometry.html', import.meta.url)) } } };
