import { defaultClientConditions } from 'vite';
import config from '../vite.config.ts';
import { workbenchFixture } from './e2e/workbench-host.ts';
export default {
  ...config,
  cacheDir: `${config.cacheDir}-workbench`,
  // Acceptance runs against the same browser dependency exports as the
  // production bundle, including Lit loaded through the A2UI catalog.
  resolve: { ...config.resolve, conditions: defaultClientConditions.map(condition => condition === 'development|production' ? 'production' : condition) },
  optimizeDeps: {
    ...config.optimizeDeps,
    // Scan every browser fixture and the lazy editor before serving modules,
    // so lazy imports cannot invalidate an already loaded dependency URL.
    entries: ['index.html', 'test/fixtures/*.html', 'src/presentation/primitives/JsonCodeView.tsx'],
  },
  plugins: [workbenchFixture(), ...(config.plugins ?? [])],
};
